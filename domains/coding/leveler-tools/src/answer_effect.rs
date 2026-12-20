//! Which calls act on the turn's answer.
//!
//! The `FinalAnswer` commitment is decided by event order: the assistant
//! message the turn ends on is the answer, and a *work* call after a message
//! proves that message was interim narration instead. Deciding that inside each
//! renderer made the classification a second truth source — the TUI owned it
//! and Web, Desktop and other clients each copied it.
//!
//! This module is the single owner. The runtime stamps the outcome onto every
//! `ToolCallStarted` it projects to a client (`leveler_tools::acts_on_answer`
//! is called once, in the client projection), and every surface reads the
//! stamped value. A surface must never re-derive it from the tool name.
//!
//! The outcome is frozen by execution presentation contract v1 (§I9) and
//! covered by the shared fixture corpus (`testdata/execution_presentation/v1/`,
//! C4 / C5 / C9 / C14).
//!
//! `update_plan` is the sharp edge of the question: it is an `Important`
//! presentation row — the reader should see the plan change — yet it is pure
//! bookkeeping, so an answer written in front of it is still the answer.
//! `update_goal(blocked)` is the opposite: it is why the run stopped, and that
//! reason is never the turn's answer.

/// Tool names whose calls record state or observe, and never do work.
///
/// Deliberately an allowlist with a conservative default. A name that is not
/// here — including any tool that does not exist yet — acts on the answer, so
/// an unrecognized call demotes a committed answer instead of silently
/// promoting stale prose to `FinalAnswer`. Never a presentation list: how
/// loudly a row is shown is the surface's own question.
pub const BOOKKEEPING_TOOLS: &[&str] = &[
    "create_checkpoint",
    "get_task",
    "git_status",
    "ls",
    // Historical spelling: rows persisted before the rename still classify
    // as the same bookkeeping call.
    "list_files",
    "spawn_agent",
    "update_goal",
    "update_plan",
    "wait_task",
];

/// Whether a started call acts on the answer: its presence proves the prose
/// before it was interim narration rather than the turn's answer.
///
/// The one authority for the question. Unknown tools answer `true` on purpose —
/// see [`BOOKKEEPING_TOOLS`].
pub fn acts_on_answer(name: &str, arguments: &str) -> bool {
    if is_silent_shell_probe(name, arguments) {
        return false;
    }
    // The goal tool is one name over two jobs: completing is bookkeeping,
    // blocking is the reason the run stopped.
    if name == "update_goal" {
        return update_goal_is_blocked(arguments);
    }
    !BOOKKEEPING_TOOLS.contains(&name)
}

/// Whether a call is a read-only shell probe (`ls`, `find`, `pwd`, an
/// existence test) rather than a command that did work.
///
/// Also read by the TUI's presentation: a probe that succeeds is not a row.
/// It is a property of the call, not of the surface that shows it, so it lives
/// with the tool vocabulary instead of being restated per renderer.
pub fn is_silent_shell_probe(name: &str, arguments: &str) -> bool {
    matches!(name, "run_command" | "shell_command" | "command")
        && leveler_core::shell_probe::is_probe(arguments, serde_json::from_str(arguments).ok())
}

/// Whether an `update_goal` call reports the run as blocked.
pub fn update_goal_is_blocked(arguments: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(arguments)
        .ok()
        .and_then(|v| {
            v.get("status")
                .and_then(|s| s.as_str())
                .map(|s| s == "blocked")
        })
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn work_after_a_message_makes_it_narration() {
        assert!(acts_on_answer("read", r#"{"path":"a"}"#));
        assert!(acts_on_answer("grep", r#"{"pattern":"x"}"#));
        assert!(acts_on_answer("apply_patch", r#"{"patch":"p"}"#));
        assert!(acts_on_answer("run_command", r#"{"program":"cargo"}"#));
        assert!(acts_on_answer("shell_command", r#"{"cmd":"cargo test"}"#));
        assert!(acts_on_answer("write", r#"{"path":"a"}"#));
    }

    #[test]
    fn bookkeeping_after_the_answer_keeps_it() {
        // `update_plan` is presented loudly and is still bookkeeping.
        assert!(!acts_on_answer("update_plan", r#"{"steps":[]}"#));
        assert!(!acts_on_answer(
            "update_goal",
            r#"{"status":"complete","summary":"done"}"#
        ));
        for name in [
            "ls",
            "get_task",
            "wait_task",
            "git_status",
            "create_checkpoint",
            "update_plan",
            "spawn_agent",
        ] {
            assert!(!acts_on_answer(name, "{}"), "{name} is bookkeeping");
        }
    }

    #[test]
    fn a_blocked_goal_is_a_boundary_not_the_answer() {
        assert!(acts_on_answer(
            "update_goal",
            r#"{"status":"blocked","summary":"缺密钥"}"#
        ));
        // Anything else the goal tool reports — complete, or an unreadable
        // payload a rejected call would carry — is bookkeeping. That is the
        // frozen v1 outcome (the TUI's `activity_visibility` read it the same
        // way), and it is the safe direction: a rejected plan/goal call did no
        // work, so it never demotes an answer.
        assert!(!acts_on_answer("update_goal", "not json"));
        assert!(!acts_on_answer("update_goal", r#"{"status":"complete"}"#));
    }

    #[test]
    fn compound_probe_commands_are_work() {
        for raw in [
            "pwd && cargo test",
            "pwd;cargo test",
            "ls | sort",
            "pwd > result.txt",
            "pwd\ncargo test",
            "ls $(cargo test)",
            "ls \x60cargo test\x60",
            "find . -delete",
            "command cargo test",
            "tree -o log",
            "find . -execdir cargo test {} +",
            r#"{"cmd":"pwd && cargo test"}"#,
            r#"{"program":"bash","args":["-c","pwd; cargo test"]}"#,
            r#"{"program":"sh","args":["-c","pwd|sort"]}"#,
            r#"{"program":"find","args":[".","-exec","cargo","test",";"]}"#,
        ] {
            assert!(acts_on_answer("run_command", raw), "{raw}");
        }
        for raw in [
            "pwd",
            "command -v cargo",
            "find . -name foo",
            r#"{"program":"sh","args":["-c","ls -la"]}"#,
        ] {
            assert!(!acts_on_answer("run_command", raw), "{raw}");
        }
    }

    #[test]
    fn observation_probes_are_not_work() {
        for arguments in [
            r#"{"program":"ls","args":["-la"]}"#,
            r#"{"program":"/bin/find","args":["."]}"#,
            r#"{"program":"pwd"}"#,
            r#"{"program":"test","args":["-f","x"]}"#,
            r#"{"cmd":"ls -la"}"#,
            r#"{"cmd":"bash -c ls"}"#,
        ] {
            assert!(
                !acts_on_answer("run_command", arguments),
                "{arguments} is a probe"
            );
            assert!(
                !acts_on_answer("shell_command", arguments),
                "{arguments} is a probe"
            );
        }
        // A one-shot probe is not a whole script, and the probe predicate reads
        // the command line as written: `bash -c 'ls'` is a quoted argument, not
        // a bare lookup, so it stays work. Both are the frozen v1 outcome.
        assert!(acts_on_answer(
            "shell_command",
            r#"{"cmd":"bash -c 'cargo test'"}"#
        ));
        assert!(acts_on_answer("shell_command", r#"{"cmd":"bash -c 'ls'"}"#));
    }

    /// The conservative default the contract's `I9` depends on: an
    /// unclassified call — a tool that does not exist yet, an MCP tool — is
    /// work, so it demotes a committed answer rather than promoting stale prose
    /// into `FinalAnswer`.
    #[test]
    fn an_unknown_tool_acts_on_the_answer() {
        assert!(acts_on_answer("brand_new_tool", "{}"));
        assert!(acts_on_answer("mcp__server__tool", r#"{"x":1}"#));
    }
}
