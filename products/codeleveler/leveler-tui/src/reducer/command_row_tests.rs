//! A command call in the conversation says, from runtime facts alone, whether
//! it is still running, for how long, how it ended, what it printed — and lets
//! the user stop that one command.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use leveler_client_protocol::{
    ClientCommand, RuntimeEvent, RuntimeStatus, SessionId, ToolCallId, UiActiveToolCall,
    UiCommandStop,
};

use super::reduce;
use crate::action::{Action, Effect, EffectCompletion};
use crate::state::{AppState, Boot, CommandTarget};
use crate::transcript::{StopRequest, ToolStatus, TranscriptItem};

fn state() -> AppState {
    let mut s = AppState::new(
        crate::theme::Theme::no_color(),
        Boot {
            session_id: SessionId::new("s1"),
            user: "u".into(),
            version: "0.1.0".into(),
            show_welcome: false,
            draft_path: None,
            history_path: None,
            context_window: 200_000,
            locale: crate::i18n::Locale::Zh,
            untrusted_config: Vec::new(),
            model_notice: None,
            thinking: None,
        },
    );
    s.size = (100, 40);
    s.conv.rect = Some((0, 2, 100, 30));
    s.conv.auto_scroll = false;
    s.conv.scroll = 0;
    s.status = RuntimeStatus::Busy;
    s
}

#[test]
fn thinking_commands_do_not_claim_success_before_runtime_confirmation() {
    use leveler_client_protocol::{UiThinkingAccess, UiThinkingState};
    use leveler_model::ThinkingLevel;

    for picker in [false, true] {
        let mut s = state();
        s.status = RuntimeStatus::Idle;
        s.thinking = Some(UiThinkingState {
            configured: ThinkingLevel::Auto,
            session_override: None,
            current: ThinkingLevel::Auto,
            effective: ThinkingLevel::Auto,
            access: UiThinkingAccess::Adjustable,
            choices: vec![ThinkingLevel::Auto, ThinkingLevel::Max],
            off_mode: None,
        });
        let input = if picker { "/thinking" } else { "/thinking max" };
        for ch in input.chars() {
            key(&mut s, KeyCode::Char(ch));
        }
        let mut effects = key(&mut s, KeyCode::Enter);
        if picker {
            key(&mut s, KeyCode::Down);
            effects = key(&mut s, KeyCode::Enter);
        }
        let [Effect::Send(command @ ClientCommand::SetThinkingLevel { .. })] = effects.as_slice()
        else {
            panic!("{effects:?}");
        };
        assert!(
            s.notification
                .as_ref()
                .is_none_or(|notice| !notice.message.contains("已设为")),
            "unconfirmed Thinking command claimed success: {:?}",
            s.notification
        );
        assert_eq!(s.thinking.as_ref().unwrap().current, ThinkingLevel::Auto);
        reduce(
            &mut s,
            Action::EffectCompleted(EffectCompletion::CommandRejected {
                command_id: leveler_client_protocol::CommandId::generate(),
                command: command.clone(),
                message: "runtime config persistence failed".into(),
                snapshot: None,
                code: None,
            }),
        );
        assert_eq!(s.thinking.as_ref().unwrap().current, ThinkingLevel::Auto);
        assert_eq!(
            s.notification.unwrap().message,
            "runtime config persistence failed"
        );
    }
}

const CMD: &str = r#"{"cmd":"certbot renew --dry-run"}"#;

fn start(s: &mut AppState, id: &str) {
    s.transcript.push_user("验证续期".into());
    reduce(
        s,
        Action::Runtime(RuntimeEvent::ToolCallStarted {
            id: ToolCallId::new(id),
            name: "shell_command".into(),
            arguments: CMD.into(),
            parallel: false,
            model_step: None,
            answer_effect: None,
        }),
    );
    // Member status and output assertions explicitly open the default receipt.
    open_groups(s);
}

fn open_groups(s: &mut AppState) {
    let groups: Vec<(usize, ToolCallId)> = s
        .transcript
        .items()
        .iter()
        .enumerate()
        .filter_map(|(i, item)| match item {
            TranscriptItem::ToolGroup(g) => g.calls.first().map(|c| (i, c.id.clone())),
            _ => None,
        })
        .collect();
    for (item, id) in groups {
        // Ensure OPEN, not "toggle": a live background run is already open by
        // default, and toggling it would close it.
        let open = crate::conversation::build::process_run_open(s, item)
            .unwrap_or_else(|| s.conv.process_fold_expanded(&id));
        if !open {
            crate::conversation::interaction::toggle_fold(s, item);
        }
    }
}

fn open_body(s: &mut AppState, id: &str) {
    open_groups(s);
    let target = s
        .transcript
        .items()
        .iter()
        .enumerate()
        .find_map(|(i, item)| {
            if let TranscriptItem::ToolGroup(g) = item {
                g.calls
                    .iter()
                    .position(|c| c.id.as_str() == id)
                    .map(|c| (i, c, g.calls[c].expanded))
            } else {
                None
            }
        })
        .expect("member");
    if !target.2 {
        crate::conversation::interaction::toggle_call(s, target.0, target.1);
    }
}

fn complete(
    s: &mut AppState,
    id: &str,
    ok: bool,
    duration_ms: u64,
    exit_code: Option<i32>,
    stop: Option<UiCommandStop>,
) {
    reduce(
        s,
        Action::Runtime(RuntimeEvent::ToolCallCompleted {
            id: ToolCallId::new(id),
            ok,
            preview: format!("exit: {}\n", exit_code.unwrap_or(0)),
            duration_ms,
            applied_diff: None,
            exit_code,
            stop,
        }),
    );
}

fn output(s: &mut AppState, id: &str, chunk: &str) {
    reduce(
        s,
        Action::Runtime(RuntimeEvent::ToolCallOutput {
            id: ToolCallId::new(id),
            stream: "stdout".into(),
            chunk: chunk.into(),
        }),
    );
}

fn plain(s: &AppState) -> Vec<String> {
    s.conversation_lines(s.conv.rect.unwrap().2 as usize)
        .iter()
        .map(crate::selection::line_to_plain)
        .collect()
}

fn row_with(s: &AppState, needle: &str) -> Option<(usize, String)> {
    plain(s)
        .into_iter()
        .enumerate()
        .find(|(_, l)| l.contains(needle))
}

fn call(s: &AppState, id: &str) -> crate::transcript::ToolCallBlock {
    s.transcript
        .tool_calls()
        .into_iter()
        .find(|c| c.id.as_str() == id)
        .cloned()
        .expect("call")
}

fn screen_row_of(s: &AppState, abs_line: usize) -> u16 {
    let (_, ry, rw, rh) = s.conv.rect.unwrap();
    let total = s.conversation_lines(rw as usize).len();
    let pad = crate::conversation::geometry::painted_top_padding(s, total, rh as usize);
    ry + (pad + abs_line) as u16
}

fn click(s: &mut AppState, col: u16, row: u16) -> Vec<Effect> {
    reduce(
        s,
        Action::Mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: col,
            row,
            modifiers: KeyModifiers::empty(),
        }),
    )
}

fn key(s: &mut AppState, code: KeyCode) -> Vec<Effect> {
    reduce(s, Action::Key(KeyEvent::new(code, KeyModifiers::empty())))
}

fn hint(s: &AppState) -> String {
    crate::render::key_hint_line(s, 120)
        .iter()
        .flat_map(|line| line.spans.iter().map(|span| span.content.as_ref()))
        .collect()
}

/// Tab until the Command focus owns the keys (regions with nothing are
/// skipped by the cycle).
fn focus_command(s: &mut AppState) {
    for _ in 0..4 {
        if s.workbench_focus == crate::state::WorkbenchFocus::Command {
            return;
        }
        key(s, KeyCode::Tab);
    }
    assert_eq!(
        s.workbench_focus,
        crate::state::WorkbenchFocus::Command,
        "the Command focus must be reachable"
    );
}

/// Screen (col, row) of the first occurrence of `needle`.
fn cell_of(s: &AppState, needle: &str) -> (u16, u16) {
    let (line, text) = row_with(s, needle).expect(needle);
    let byte = text.find(needle).unwrap();
    let col = unicode_width::UnicodeWidthStr::width(&text[..byte]) as u16;
    (s.conv.rect.unwrap().0 + col, screen_row_of(s, line))
}

#[test]
fn a_running_command_says_it_is_running_without_a_permanent_stop_label() {
    let mut s = state();
    s.elapsed_secs = 3;
    start(&mut s, "c1");
    s.elapsed_secs = 45;
    let (_, head) = row_with(&s, "$ certbot").expect("command row");
    assert!(
        head.contains("● $ certbot renew --dry-run · 42s"),
        "{head:?}"
    );
    assert!(
        !head.contains("停止"),
        "the stop is contextual, never a permanent right-hand label: {head:?}"
    );
}

/// The clock ticks without any transcript change: the row must repaint it
/// instead of serving a frame cached before the second rolled over.
#[test]
fn the_running_clock_advances_with_the_app_tick() {
    let mut s = state();
    start(&mut s, "c1");
    s.elapsed_secs = 10;
    assert!(
        row_with(&s, "$ certbot renew --dry-run · 10s").is_some(),
        "{:?}",
        plain(&s)
    );
    s.elapsed_secs = 11;
    assert!(
        row_with(&s, "$ certbot renew --dry-run · 11s").is_some(),
        "{:?}",
        plain(&s)
    );
}

#[test]
fn terminal_rows_name_how_the_command_ended() {
    let mut s = state();
    start(&mut s, "ok");
    complete(&mut s, "ok", true, 18_200, Some(0), None);
    assert!(
        row_with(&s, "● $ certbot renew --dry-run · 18.2s").is_some(),
        "{:?}",
        plain(&s)
    );

    let mut s = state();
    start(&mut s, "bad");
    complete(&mut s, "bad", false, 18_200, Some(1), None);
    assert!(
        row_with(&s, "● ✗ $ certbot renew --dry-run · 18.2s · exit 1").is_some(),
        "{:?}",
        plain(&s)
    );

    let mut s = state();
    start(&mut s, "stopped");
    complete(
        &mut s,
        "stopped",
        false,
        1_500,
        None,
        Some(UiCommandStop::Confirmed),
    );
    assert_eq!(call(&s, "stopped").status, ToolStatus::Cancelled);
    assert!(
        row_with(&s, "● $ certbot renew --dry-run · 已停止 · 1.5s").is_some(),
        "{:?}",
        plain(&s)
    );
}

/// Stopping a command at the live edge keeps following it. Dogfood: the stop
/// click pinned the viewport like a disclosure click, so the stopped row's
/// result and the model's answer landed below the screen behind the scroll badge.
#[test]
fn stopping_a_command_at_the_live_edge_keeps_following() {
    let mut s = state();
    start(&mut s, "c1");
    s.conv.auto_scroll = true;
    focus_command(&mut s);
    key(&mut s, KeyCode::Char('x'));
    assert_eq!(call(&s, "c1").stop, StopRequest::Sent);
    assert!(s.conv.auto_scroll, "a stop must not leave auto-follow");
}

/// A command the sandbox ran without the network, and that failed reaching
/// it, reads as a permission the user has not granted — not as a broken
/// command followed by an unexplained prompt.
#[test]
fn a_network_denied_command_reads_as_needing_network_permission() {
    let mut s = state();
    start(&mut s, "net");
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ToolCallCompleted {
            id: ToolCallId::new("net"),
            ok: false,
            preview: format!(
                "{} This command ran with network access blocked by the sandbox…\n\nexit: 6\n--- stderr ---\ncurl: (6) Could not resolve host: example.com",
                crate::activity_stream::NETWORK_PERMISSION_REQUIRED
            ),
            duration_ms: 300,
            applied_diff: None,
            exit_code: Some(6),
            stop: None,
        }),
    );
    open_body(&mut s, "net");
    let rows = plain(&s);
    assert!(
        row_with(&s, "⚠ $ certbot renew --dry-run · 需要网络权限").is_some(),
        "{rows:?}"
    );
    assert!(!rows.iter().any(|r| r.contains("✗")), "{rows:?}");
    assert!(
        rows.iter().any(|r| r.contains("本次在断网沙箱中运行")),
        "{rows:?}"
    );
    assert!(
        !rows
            .iter()
            .any(|r| r.contains(crate::activity_stream::NETWORK_PERMISSION_REQUIRED)),
        "the model-facing marker never reaches the user: {rows:?}"
    );
}

/// A command handed to the background was STARTED, not finished: the call
/// returns the moment the process detaches. The row said "✓ 执行命令 · 已完成
/// · 0.0s" over a bench that would run for five minutes.
#[test]
fn a_backgrounded_command_says_it_started_not_that_it_finished() {
    let mut s = state();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ToolCallStarted {
            id: ToolCallId::new("bg"),
            name: "run_command".into(),
            arguments: r#"{"program":"node","args":["bench/run.js","40000"],"background":true}"#
                .into(),
            parallel: false,
            model_step: None,
            answer_effect: None,
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ToolCallCompleted {
            id: ToolCallId::new("bg"),
            ok: true,
            preview: "background task started\ntask_id: t-1\nstatus: running".into(),
            duration_ms: 12,
            applied_diff: None,
            exit_code: Some(0),
            stop: None,
        }),
    );
    open_body(&mut s, "bg");
    let rows = plain(&s);
    assert!(
        rows.iter().any(|r| r.contains("后台运行")),
        "the row says it started: {rows:?}"
    );
    assert!(
        !rows.iter().any(|r| r.contains("已完成")),
        "and never that it finished: {rows:?}"
    );
}

/// A failed command's one-line note is what went wrong, not the exit code the
/// head already states or a stream header.
#[test]
fn a_failed_command_summarizes_its_error_not_its_exit_code() {
    let mut s = state();
    start(&mut s, "t");
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ToolCallCompleted {
            id: ToolCallId::new("t"),
            ok: false,
            preview: "exit: 101\n--- stdout ---\nrunning 1 test\ntest cli::tests::rollback ... FAILED\n--- stderr ---\n   Compiling envgate v0.1.0\nerror: test failed, to rerun pass `--bin envgate`".into(),
            duration_ms: 16_900,
            applied_diff: None,
            exit_code: Some(101),
            stop: None,
        }),
    );
    open_body(&mut s, "t");
    let rows = plain(&s);
    assert!(
        rows.iter()
            .any(|r| r.contains("test cli::tests::rollback ... FAILED")),
        "the first line reporting a failure: {rows:?}"
    );
    assert!(rows.iter().any(|r| r.contains("exit 101")), "{rows:?}");

    // A multi-binary `cargo test`: the first suite passed, and its summary
    // says "0 failed". Reading that as the reason left "失败 · exit 101" over
    // "test result: ok. 11 passed; 0 failed" — a passing line under a failure.
    let mut s = state();
    start(&mut s, "u");
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ToolCallCompleted {
            id: ToolCallId::new("u"),
            ok: false,
            preview: "exit: 101\n--- stdout ---\ntest result: ok. 11 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out\nrunning 5 tests\ntest default_outputs_all_stats ... FAILED\n--- stderr ---\nerror: test failed, to rerun pass `--test cli`".into(),
            duration_ms: 2_900,
            applied_diff: None,
            exit_code: Some(101),
            stop: None,
        }),
    );
    open_body(&mut s, "u");
    let rows = plain(&s);
    assert!(
        rows.iter()
            .any(|r| r.contains("test default_outputs_all_stats ... FAILED")),
        "a zero count is not a failure report: {rows:?}"
    );

    // A runner that prints progress first and marks failures with ✗ (colored).
    let mut s = state();
    start(&mut s, "v");
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ToolCallCompleted {
            id: ToolCallId::new("v"),
            ok: false,
            preview: "exit: 1\n--- stdout ---\n▸ 1. userProfile · 首次 get 自动建账\n  \u{1b}[32m✓\u{1b}[0m 建账\n  \u{1b}[31m✗\u{1b}[0m B 第三笔触顶 cap，cut=80\n\u{1b}[31m✗ 11 failed\u{1b}[0m · 85 passed".into(),
            duration_ms: 200,
            applied_diff: None,
            exit_code: Some(1),
            stop: None,
        }),
    );
    open_body(&mut s, "v");
    let rows = plain(&s);
    assert!(
        rows.iter()
            .any(|r| r.contains("✗ B 第三笔触顶 cap，cut=80")),
        "{rows:?}"
    );

    let mut s = state();
    start(&mut s, "u");
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ToolCallCompleted {
            id: ToolCallId::new("u"),
            ok: false,
            preview: "exit: 2\n--- stderr ---\nls: nope: No such file or directory".into(),
            duration_ms: 100,
            applied_diff: None,
            exit_code: Some(2),
            stop: None,
        }),
    );
    open_body(&mut s, "u");
    let rows = plain(&s);
    assert!(
        rows.iter()
            .any(|r| r.contains("ls: nope: No such file or directory")),
        "without an error line, the first thing it printed: {rows:?}"
    );
}

/// The diff is whatever `/diff` last fetched; nothing refreshes it when a turn
/// ends. A later turn's end line must not repeat that old count as if the turn
/// had changed those files.
#[test]
fn a_turn_end_does_not_repeat_an_earlier_diff() {
    use leveler_client_protocol::{UiDiff, UiDiffFile};
    let mut s = state();
    let answer = |s: &mut AppState, id: &str| {
        let message_id = leveler_client_protocol::MessageId::new(id);
        for event in [
            RuntimeEvent::AssistantMessageStarted {
                message_id: message_id.clone(),
            },
            RuntimeEvent::AssistantTextDelta {
                message_id: message_id.clone(),
                delta: "好了。".into(),
            },
            RuntimeEvent::AssistantMessageCompleted { message_id },
            RuntimeEvent::TurnCompleted,
        ] {
            reduce(s, Action::Runtime(event));
        }
    };
    start(&mut s, "a");
    complete(&mut s, "a", true, 1_000, Some(0), None);
    let file = |path: &str| UiDiffFile {
        path: path.into(),
        added: 1,
        removed: 0,
        patch: None,
    };
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::DiffUpdated {
            query_id: None,
            diff: UiDiff {
                files: (0..7).map(|i| file(&format!("f{i}.rs"))).collect(),
            },
        }),
    );
    answer(&mut s, "m1");
    assert!(
        plain(&s).iter().any(|r| r.contains("7 个文件")),
        "the turn that saw the diff may say so: {:?}",
        plain(&s)
    );

    start(&mut s, "b");
    complete(&mut s, "b", true, 1_000, Some(0), None);
    answer(&mut s, "m2");
    let ends: Vec<String> = plain(&s)
        .into_iter()
        .filter(|r| r.contains("任务已完成"))
        .collect();
    assert_eq!(ends.len(), 2, "{ends:?}");
    assert!(!ends[1].contains("个文件"), "{ends:?}");
}

#[test]
fn the_network_permission_tag_is_the_one_the_runtime_writes() {
    assert_eq!(
        crate::activity_stream::NETWORK_PERMISSION_REQUIRED,
        leveler_tools::recoverable::NETWORK_PERMISSION_REQUIRED
    );
}

/// The dogfooded shape, through the real path: a `git grep` that matched
/// nothing exits 1 with an empty stderr, and the sandbox's write-confinement
/// note rides along in the preview. The rendered conversation named that note
/// as the reason the command failed.
#[test]
fn a_sandbox_policy_note_is_not_rendered_as_a_failure_reason() {
    let mut s = state();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ToolCallStarted {
            id: ToolCallId::new("g1"),
            name: "run_command".into(),
            arguments: r#"{"program":"git","args":["grep","ZZZ_NOT_FOUND_ZZZ_9f3a"]}"#.into(),
            parallel: false,
            model_step: None,
            answer_effect: None,
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ToolCallCompleted {
            id: ToolCallId::new("g1"),
            ok: false,
            preview: format!(
                "exit: 1\n{}",
                leveler_tools::recoverable::sandbox_write_denied()
            ),
            duration_ms: 200,
            applied_diff: None,
            exit_code: Some(1),
            stop: None,
        }),
    );
    open_body(&mut s, "g1");
    let rendered = plain(&s).join("\n");
    assert!(
        rendered.contains("git grep ZZZ_NOT_FOUND_ZZZ_9f3a") && rendered.contains("exit 1"),
        "{rendered}"
    );
    assert!(
        !rendered.contains("[execution policy]"),
        "a note on HOW the command ran is not WHY it failed: {rendered}"
    );
}

/// A stop the runtime could not confirm is not a stop, and not a failure.
#[test]
fn an_unconfirmed_stop_is_unknown_never_stopped_or_failed() {
    let mut s = state();
    start(&mut s, "c1");
    complete(
        &mut s,
        "c1",
        false,
        1_500,
        None,
        Some(UiCommandStop::Unconfirmed),
    );
    assert_eq!(call(&s, "c1").status, ToolStatus::Unknown);
    let (_, head) = row_with(&s, "$ certbot").unwrap();
    assert!(
        head.contains("? $ certbot renew --dry-run · 状态未知"),
        "{head:?}"
    );
    assert!(
        !head.contains("已停止") && !head.contains("失败"),
        "{head:?}"
    );
}

/// A turn that ends with no terminal for a running call leaves that call's
/// outcome unknown — the UI holds no fact that it failed.
#[test]
fn a_turn_ending_under_a_running_command_leaves_it_unknown() {
    let mut s = state();
    start(&mut s, "c1");
    reduce(&mut s, Action::Runtime(RuntimeEvent::TurnCancelled));
    assert_eq!(call(&s, "c1").status, ToolStatus::Unknown);
}

#[test]
fn x_stops_the_focused_command_requesting_only_that_one() {
    let mut s = state();
    start(&mut s, "c1");
    s.elapsed_secs = 5;
    focus_command(&mut s);
    let effects = key(&mut s, KeyCode::Char('x'));
    assert_eq!(
        effects,
        vec![Effect::Send(ClientCommand::CancelToolCall {
            session_id: SessionId::new("s1"),
            call_id: ToolCallId::new("c1"),
        })]
    );
    assert_eq!(call(&s, "c1").stop, StopRequest::Sent);
    let (_, head) = row_with(&s, "$ certbot").unwrap();
    assert!(
        head.ends_with("· 正在停止…"),
        "no running clock once asked to stop: {head:?}"
    );

    // Stopping is intent; only the runtime's terminal says it stopped.
    complete(
        &mut s,
        "c1",
        false,
        5_000,
        None,
        Some(UiCommandStop::Confirmed),
    );
    assert!(
        row_with(&s, "● $ certbot renew --dry-run · 已停止").is_some(),
        "{:?}",
        plain(&s)
    );
}

/// The focused row wears the selection marker so several running commands are
/// distinguishable, and the marker leaves with the focus.
#[test]
fn only_the_focused_running_command_wears_the_selection_marker() {
    let mut s = state();
    start(&mut s, "c1");
    assert!(
        !plain(&s).iter().any(|l| l.contains("→ ● $ certbot")),
        "unfocused rows keep the execution anchor: {:?}",
        plain(&s)
    );
    focus_command(&mut s);
    assert!(
        plain(&s).iter().any(|l| l.contains("→ ● $ certbot")),
        "the focused row takes the selection marker: {:?}",
        plain(&s)
    );
}

/// With several commands running, `x` stops the focused one and leaves the
/// others alone — the id is the execution's, never "the latest" one.
#[test]
fn x_among_several_running_commands_stops_only_the_focused_one() {
    let mut s = state();
    start(&mut s, "c1");
    start(&mut s, "c2");
    start(&mut s, "c3");
    focus_command(&mut s);
    // The first candidate is focused; step to the second.
    key(&mut s, KeyCode::Down);
    let effects = key(&mut s, KeyCode::Char('x'));
    assert_eq!(
        effects,
        vec![Effect::Send(ClientCommand::CancelToolCall {
            session_id: SessionId::new("s1"),
            call_id: ToolCallId::new("c2"),
        })]
    );
    assert_eq!(call(&s, "c1").stop, StopRequest::None, "A keeps running");
    assert_eq!(call(&s, "c2").stop, StopRequest::Sent, "B was stopped");
    assert_eq!(call(&s, "c3").stop, StopRequest::None, "C keeps running");
}

/// Explicit keyboard command focus reveals the selected execution before the
/// stop key can act on it; automatic tool events keep the receipt folded.
#[test]
fn keyboard_focus_reveals_the_selected_command_before_stopping_it() {
    let mut s = state();
    s.transcript.push_user("run two commands".into());
    for (id, arg) in [("first", "first-visible"), ("second", "second-visible")] {
        reduce(
            &mut s,
            Action::Runtime(RuntimeEvent::ToolCallStarted {
                id: ToolCallId::new(id),
                name: "run_command".into(),
                arguments: serde_json::json!({"program":"echo", "args":[arg]}).to_string(),
                parallel: true,
                model_step: Some(0),
                answer_effect: None,
            }),
        );
    }
    assert!(row_with(&s, "first-visible").is_none());
    assert!(row_with(&s, "second-visible").is_none());
    assert!(plain(&s).iter().any(|l| l.contains("执行了 2 个命令")));
    focus_command(&mut s);
    assert_eq!(
        s.command_selected,
        Some(CommandTarget::Call(ToolCallId::new("first")))
    );
    assert!(
        row_with(&s, "→ ● $ echo first-visible").is_some(),
        "keyboard focus reveals the actual selected command: {:?}",
        plain(&s)
    );
    let (_, selected_row) = cell_of(&s, "→ ● $ echo first-visible");
    let (_, top, _, height) = s.conv.rect.unwrap();
    assert!(
        (top..top + height).contains(&selected_row),
        "selected row is on screen"
    );
    assert!(
        !call(&s, "first").expanded,
        "focus does not change the output drawer"
    );
    key(&mut s, KeyCode::Down);
    assert_eq!(
        s.command_selected,
        Some(CommandTarget::Call(ToolCallId::new("second")))
    );
    assert!(
        row_with(&s, "→ ● $ echo second-visible").is_some(),
        "moving selection reveals the next command: {:?}",
        plain(&s)
    );
    let (_, selected_row) = cell_of(&s, "→ ● $ echo second-visible");
    assert!(
        (top..top + height).contains(&selected_row),
        "next selected row is on screen"
    );
    let effects = key(&mut s, KeyCode::Char('x'));
    assert_eq!(
        effects,
        vec![Effect::Send(ClientCommand::CancelToolCall {
            session_id: SessionId::new("s1"),
            call_id: ToolCallId::new("second"),
        })]
    );
    assert_eq!(call(&s, "first").stop, StopRequest::None);
    assert_eq!(call(&s, "second").stop, StopRequest::Sent);
}

/// The contextual hint names the stop only while a running command holds the
/// focus, and gives the row back when the focus leaves.
#[test]
fn the_stop_hint_appears_only_with_a_focused_running_command() {
    let mut s = state();
    start(&mut s, "c1");
    assert!(!hint(&s).contains("x 停止"), "{}", hint(&s));
    focus_command(&mut s);
    assert!(hint(&s).contains("Enter 展开 · x 停止"), "{}", hint(&s));
    key(&mut s, KeyCode::Tab);
    assert!(!hint(&s).contains("x 停止"), "{}", hint(&s));
}

/// Without a live turn there is no execution to cancel. A residual `Running`
/// row from replay or a lagged resync must not expose `CancelToolCall`.
#[test]
fn a_command_is_not_stoppable_without_a_live_turn() {
    let mut s = state();
    start(&mut s, "c1");
    // The turn ended with no terminal for the call: the row still reads
    // Running, but nothing is executing it now.
    s.status = RuntimeStatus::Idle;
    assert!(s.stoppable_commands().is_empty());
    assert!(s.focused_command().is_none());
    s.workbench_focus = crate::state::WorkbenchFocus::Command;
    s.command_selected = Some(CommandTarget::Call(ToolCallId::new("c1")));
    let effects = key(&mut s, KeyCode::Char('x'));
    assert!(effects.is_empty(), "no live stop: {effects:?}");
    assert_eq!(call(&s, "c1").stop, StopRequest::None);
}

/// A finished command leaves the candidate set: `x` can no longer reach it.
#[test]
fn a_finished_command_leaves_the_candidate_set() {
    let mut s = state();
    start(&mut s, "c1");
    focus_command(&mut s);
    complete(&mut s, "c1", true, 10, Some(0), None);
    assert!(s.stoppable_commands().is_empty());
    assert!(s.focused_command().is_none());
    let effects = key(&mut s, KeyCode::Char('x'));
    assert!(effects.is_empty(), "{effects:?}");
}

/// A selection left pointing at a finished execution must never fall through
/// to a different, still-running one.
#[test]
fn a_stale_selection_stops_nothing() {
    let mut s = state();
    start(&mut s, "c1");
    focus_command(&mut s);
    assert_eq!(
        s.command_selected,
        Some(CommandTarget::Call(ToolCallId::new("c1")))
    );
    complete(&mut s, "c1", true, 10, Some(0), None);
    start(&mut s, "c2");
    let effects = key(&mut s, KeyCode::Char('x'));
    assert!(effects.is_empty(), "{effects:?}");
    assert_eq!(
        call(&s, "c2").stop,
        StopRequest::None,
        "C2 must not be stopped by C1's stale focus"
    );
}

#[test]
fn a_stop_whose_delivery_is_unknown_says_so() {
    let mut s = state();
    start(&mut s, "c1");
    focus_command(&mut s);
    let effects = key(&mut s, KeyCode::Char('x'));
    let Effect::Send(command) = effects[0].clone() else {
        panic!("{effects:?}")
    };
    reduce(
        &mut s,
        Action::EffectCompleted(EffectCompletion::CommandUncertain {
            command_id: leveler_client_protocol::CommandId::generate(),
            command,
            snapshot: None,
        }),
    );
    assert_eq!(call(&s, "c1").stop, StopRequest::Uncertain);
    let (_, head) = row_with(&s, "$ certbot").unwrap();
    assert!(head.contains("停止状态未知"), "{head:?}");
    assert!(!head.contains("已停止"), "{head:?}");
}

#[test]
fn a_refused_stop_returns_the_row_to_running() {
    let mut s = state();
    start(&mut s, "c1");
    focus_command(&mut s);
    let effects = key(&mut s, KeyCode::Char('x'));
    let Effect::Send(command) = effects[0].clone() else {
        panic!("{effects:?}")
    };
    reduce(
        &mut s,
        Action::EffectCompleted(EffectCompletion::CommandRejected {
            command_id: leveler_client_protocol::CommandId::generate(),
            command,
            message: "该命令已结束或尚未开始执行,无需停止".into(),
            snapshot: None,
            code: None,
        }),
    );
    assert_eq!(call(&s, "c1").stop, StopRequest::None);
    let (_, head) = row_with(&s, "$ certbot").unwrap();
    assert!(head.contains("● $ certbot renew --dry-run · "), "{head:?}");
    assert!(!head.contains("正在停止"), "{head:?}");
}

/// A live command keeps output behind its drawer until clicked; closing the
/// drawer restores the compact header without exposing output.
#[test]
fn a_running_command_keeps_output_folded_until_clicked() {
    let mut s = state();
    start(&mut s, "c1");
    s.elapsed_secs = 1;
    output(&mut s, "c1", "Processing /etc/letsencrypt/renewal\n");
    for i in 1..=10 {
        output(&mut s, "c1", &format!("Waiting for DNS {i}\n"));
    }
    assert!(
        row_with(&s, "Waiting for DNS 10").is_none(),
        "live output stays folded until the member is clicked"
    );
    let (_, row) = cell_of(&s, "$ certbot");
    click(&mut s, 6, row);
    assert!(call(&s, "c1").expanded);
    assert!(
        row_with(&s, "Processing /etc/letsencrypt").is_some(),
        "{:?}",
        plain(&s)
    );

    let (_, row) = cell_of(&s, "$ certbot");
    click(&mut s, 6, row);
    assert!(!call(&s, "c1").expanded);
    assert!(row_with(&s, "Processing /etc/letsencrypt").is_none());
    assert!(row_with(&s, "Waiting for DNS 10").is_none());
}

/// The same logical block settles in place: the tail leaves, the row stays,
/// and no second row for the finished command appears.
#[test]
fn a_command_settles_in_place_without_a_duplicate_row() {
    let mut s = state();
    start(&mut s, "c1");
    s.elapsed_secs = 1;
    output(&mut s, "c1", "Congratulations, all renewals succeeded\n");
    assert!(row_with(&s, "Congratulations").is_none());
    complete(&mut s, "c1", true, 14_200, Some(0), None);
    let rows = plain(&s);
    let command_rows = rows.iter().filter(|r| r.contains("$ certbot")).count();
    assert_eq!(command_rows, 1, "{rows:?}");
    assert!(
        row_with(&s, "● $ certbot renew --dry-run · 14.2s").is_some(),
        "{rows:?}"
    );
    assert!(
        row_with(&s, "Congratulations").is_none(),
        "settled output leaves: {rows:?}"
    );
}

/// A failed member preserves its diagnostic when the user opens its bounded
/// output, even when the diagnostic arrived separately from streamed stdout.
#[test]
fn a_failed_command_restores_diagnostic_and_omitted_output_on_click() {
    let mut s = state();
    start(&mut s, "c1");
    let chunk: String = (1..=60).map(|i| format!("line {i}\n")).collect();
    output(&mut s, "c1", &chunk);
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ToolCallCompleted {
            id: ToolCallId::new("c1"),
            ok: false,
            preview: "error[E0277]: cannot add `&str` to `u64`\n".into(),
            duration_ms: 120,
            applied_diff: None,
            exit_code: Some(101),
            stop: None,
        }),
    );
    assert!(
        !plain(&s).iter().any(|l| l.contains("cannot add")),
        "the member error is hidden before disclosure"
    );
    let (_, row) = cell_of(&s, "$ certbot");
    click(&mut s, 6, row);
    assert!(
        plain(&s).iter().any(|l| l.contains("cannot add")),
        "click restores the actual diagnostic"
    );
    assert!(
        plain(&s).iter().any(|l| l.contains("行未显示")),
        "bounded output discloses omitted lines"
    );
}

#[test]
fn expanded_output_is_bounded_and_says_what_it_hid() {
    let mut s = state();
    start(&mut s, "c1");
    let chunk: String = (1..=200).map(|i| format!("line {i}\n")).collect();
    output(&mut s, "c1", &chunk);
    let (_, row) = cell_of(&s, "$ certbot");
    click(&mut s, 6, row);
    let lines = plain(&s);
    let trimmed: Vec<&str> = lines.iter().map(|l| l.trim()).collect();
    assert!(
        trimmed.contains(&"line 1"),
        "the opening (where an error location lives) must survive: {lines:?}"
    );
    assert!(
        trimmed.contains(&"line 200"),
        "the closing summary must survive: {lines:?}"
    );
    let omitted = lines
        .iter()
        .find(|l| l.contains("行未显示"))
        .unwrap_or_else(|| panic!("the omitted middle must be named: {lines:?}"));
    assert!(
        omitted.contains("其余") && omitted.contains("174"),
        "the count is of the OMITTED MIDDLE (200 - 6 head - 20 tail), not a dropped head: {omitted:?}"
    );
    assert!(
        !lines.iter().any(|l| l.contains("line 100")),
        "the middle is omitted, not drawn: {lines:?}"
    );
    assert!(lines.len() < 60, "{}", lines.len());
}

/// Two commands the runtime ran in one concurrent burst each keep their own
/// status, clock, output and disclosure.
#[test]
fn parallel_commands_keep_independent_identity() {
    let mut s = state();
    s.transcript.push_user("并行验证".into());
    for id in ["a", "b"] {
        reduce(
            &mut s,
            Action::Runtime(RuntimeEvent::ToolCallStarted {
                id: ToolCallId::new(id),
                name: "run_command".into(),
                arguments: format!(r#"{{"program":"echo","args":["{id}"]}}"#),
                parallel: true,
                model_step: None,
                answer_effect: None,
            }),
        );
    }
    open_groups(&mut s);
    output(&mut s, "a", "from a\n");
    complete(&mut s, "b", true, 2_000, Some(0), None);
    let lines = plain(&s);
    assert!(lines.iter().any(|l| l.contains("并行")), "{lines:?}");
    assert!(
        lines.iter().any(|l| l.contains("● $ echo a"))
            && lines.iter().any(|l| l.contains("● $ echo b · 2.0s")),
        "{lines:?}"
    );
    let (_, row) = cell_of(&s, "$ echo a");
    click(&mut s, 8, row);
    assert!(call(&s, "a").expanded);
    assert!(!call(&s, "b").expanded);
    assert!(row_with(&s, "from a").is_some(), "{:?}", plain(&s));
}

/// Reconnecting to a long command keeps its runtime-measured clock and what
/// it already printed.
#[test]
fn a_reconnect_restores_the_running_clock_and_output() {
    let mut s = state();
    let mut snap = leveler_client_protocol::UiSessionSnapshot {
        identity: None,
        history: None,
        id: SessionId::new("s1"),
        execution_workspace: None,
        repository: Some("/repo".into()),
        task_status: None,
        task_terminal: None,
        goal: "g".into(),
        title: None,
        model: None,
        configured_model: None,
        model_switch: None,
        mode: leveler_client_protocol::PermissionProfile::Assisted,
        permission_contract: leveler_client_protocol::PermissionContract::V1,
        branch: None,
        status: "busy".into(),
        finalization_stage: None,
        messages: Vec::new(),
        pending_interactions: Vec::new(),
        available_models: Vec::new(),
        vision: false,
        last_sequence: None,
        latest_turn_ordinal: None,
        active_tools: Vec::new(),
        interrupted_tool_calls: Vec::new(),
        active_background_tasks: Vec::new(),
        background_tasks: Vec::new(),
        plan: None,
        diff: None,
        checkpoints: Vec::new(),
        recaps: Vec::new(),
        user_shells: Vec::new(),
        completion_report: None,
        thinking: None,
        work_profile: None,
        collaboration: None,
        execution_task: None,
        children: Vec::new(),
        foreign_origin: None,
        startup_recovery: None,
    };
    snap.active_tools = vec![UiActiveToolCall {
        timing: None,
        id: ToolCallId::new("c1"),
        name: "shell_command".into(),
        arguments: CMD.into(),
        elapsed_ms: 90_000,
        output_tail: "Processing renewal\n".into(),
        output_truncated: false,
        model_step: None,
        answer_effect: None,
    }];
    s.elapsed_secs = 0;
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionOpened { session: snap }),
    );
    open_groups(&mut s);
    let call = call(&s, "c1");
    assert_eq!(call.output, "Processing renewal\n");
    assert!(
        row_with(&s, "$ certbot renew --dry-run · 1m 30s").is_some(),
        "{:?}",
        plain(&s)
    );
    assert!(matches!(
        s.transcript.items().last(),
        Some(TranscriptItem::ToolGroup(_))
    ));
}

/// A clean mixed stretch wears its stage header, and that parent row is the
/// click target. The group still opens — the hierarchy must not cost the only
/// mouse route to a call's output.
#[test]
fn clicking_a_mixed_group_header_reveals_each_calls_own_drawer() {
    let mut s = state();
    s.transcript.push_user("看看状态".into());
    for (id, name, args) in [
        ("t1", "custom_probe", r#"{"path":"README.md"}"#),
        ("t2", "custom_scan", r#"{"pattern":"TaskStatus"}"#),
    ] {
        reduce(
            &mut s,
            Action::Runtime(RuntimeEvent::ToolCallStarted {
                id: ToolCallId::new(id),
                name: name.into(),
                arguments: args.into(),
                parallel: false,
                model_step: None,
                answer_effect: None,
            }),
        );
        reduce(
            &mut s,
            Action::Runtime(RuntimeEvent::ToolCallCompleted {
                id: ToolCallId::new(id),
                ok: true,
                preview: format!("{id} output line\n"),
                duration_ms: 5,
                applied_diff: None,
                exit_code: None,
                stop: None,
            }),
        );
    }
    reduce(&mut s, Action::Runtime(RuntimeEvent::TurnAnswered));

    // The stage header is the parent row, and it is the click target.
    assert!(
        plain(&s).iter().any(|l| l.contains("完成 2 项操作")),
        "{:?}",
        plain(&s)
    );
    assert!(
        row_with(&s, "README.md").is_none(),
        "member targets start hidden"
    );

    let (col, row) = cell_of(&s, "完成 2 项操作");
    click(&mut s, col, row);
    assert!(row_with(&s, "README.md").is_some());
    assert!(
        !plain(&s).iter().any(|l| l.contains("t1 output line")),
        "parent opens headers only"
    );
    let (col, row) = cell_of(&s, "README.md");
    click(&mut s, col, row);
    let (col, row) = cell_of(&s, "TaskStatus");
    click(&mut s, col, row);
    assert!(
        plain(&s).iter().any(|l| l.contains("t1 output line"))
            && plain(&s).iter().any(|l| l.contains("t2 output line")),
        "each child has an independent output drawer: {:?}",
        plain(&s)
    );
    // The open group is taller, so the row moved: ask again where it is.
    let (col, row) = cell_of(&s, "完成 2 项操作");
    click(&mut s, col, row);
    assert!(
        !plain(&s).iter().any(|l| l.contains("t1 output line")),
        "and closes it again: {:?}",
        plain(&s)
    );
    // Presentation only: both calls are still two calls.
    assert_eq!(s.transcript.tool_calls().len(), 2);
}

/// A failed `RequestDiff` must not be shown as loading or as "no changes".
#[test]
fn diff_failed_is_a_distinct_state_from_loading_and_empty() {
    use leveler_client_protocol::{CommandId, UiDiff};

    let mut s = state();
    let query = CommandId::generate();
    s.diff_pending = true;
    s.diff_query = Some(query.clone());
    s.diff = None;

    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::DiffFailed {
            query_id: Some(query.clone()),
            message: "fatal: not a git repository".into(),
        }),
    );
    assert!(!s.diff_pending, "the request is no longer in flight");
    assert_eq!(
        s.diff_error.as_deref(),
        Some("fatal: not a git repository"),
        "the failure fact is kept"
    );
    assert!(s.diff.is_none(), "no stale listing is shown as the answer");

    // A foreign reply must not clear this client's error.
    let other = CommandId::generate();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::DiffFailed {
            query_id: Some(other),
            message: "someone else's failure".into(),
        }),
    );
    assert_eq!(s.diff_error.as_deref(), Some("fatal: not a git repository"));

    // A later successful (empty) answer is a real "no changes" and clears it.
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::DiffUpdated {
            query_id: None,
            diff: UiDiff { files: vec![] },
        }),
    );
    assert!(s.diff_error.is_none(), "success clears the failure");
    assert!(s.diff.is_some(), "an empty diff is still a loaded answer");
}

#[test]
fn command_status_omits_command_on_start_and_heartbeat() {
    let mut s = state();
    start(&mut s, "command-status");
    assert_eq!(s.activity.as_deref(), Some("命令运行中"));
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::CommandProgress {
            label: "du -sh ~/Develop/* | sort -rh | head -20".into(),
            elapsed_ms: 24_000,
        }),
    );
    assert_eq!(s.activity.as_deref(), Some("命令运行中"));
    assert_eq!(s.activity_elapsed_secs, Some(24));
}

#[test]
fn background_command_identity_is_complete_live_and_restored() {
    let mut s = state();
    let script = format!(
        "printf '甲乙  丙丁'\n{}\nprintf 'FINAL_COMMAND_MARKER'",
        "echo content; ".repeat(30)
    );
    let program = "/custom path/bash";
    let args = vec!["-c".to_string(), script.clone()];
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::BackgroundTaskStarted {
            task_id: "full-command".into(),
            program: program.into(),
            args: args.clone(),
            pid: Some(42),
        }),
    );
    let live_label = s.background_task_labels["full-command"].label.clone();
    assert!(live_label.contains("FINAL_COMMAND_MARKER"), "{live_label}");
    assert!(
        live_label.starts_with("'/custom path/bash' -c '"),
        "{live_label}"
    );
    assert!(live_label.contains("甲乙  丙丁") && live_label.contains('\n'));
    let mut snap = leveler_client_protocol::UiSessionSnapshot {
        identity: None,
        history: None,
        id: SessionId::new("s1"),
        execution_workspace: None,
        repository: Some("/repo".into()),
        task_status: None,
        task_terminal: None,
        goal: "g".into(),
        title: None,
        model: None,
        configured_model: None,
        model_switch: None,
        mode: leveler_client_protocol::PermissionProfile::Assisted,
        permission_contract: leveler_client_protocol::PermissionContract::V1,
        branch: None,
        status: "busy".into(),
        finalization_stage: None,
        messages: Vec::new(),
        pending_interactions: Vec::new(),
        available_models: Vec::new(),
        vision: false,
        last_sequence: None,
        latest_turn_ordinal: None,
        active_tools: Vec::new(),
        interrupted_tool_calls: Vec::new(),
        active_background_tasks: Vec::new(),
        background_tasks: Vec::new(),
        plan: None,
        diff: None,
        checkpoints: Vec::new(),
        recaps: Vec::new(),
        user_shells: Vec::new(),
        completion_report: None,
        thinking: None,
        work_profile: None,
        collaboration: None,
        execution_task: None,
        children: Vec::new(),
        foreign_origin: None,
        startup_recovery: None,
    };
    snap.active_background_tasks = vec![leveler_client_protocol::UiActiveBackgroundTask {
        task_id: "full-command".into(),
        program: program.into(),
        args,
        elapsed_ms: 90_000,
        pid: Some(42),
        ready_evidence: None,
        lifetime: None,
    }];
    let mut restored = state();
    reduce(
        &mut restored,
        Action::Runtime(RuntimeEvent::SessionOpened { session: snap }),
    );
    assert_eq!(
        restored.background_task_labels["full-command"].label,
        live_label
    );
}

#[test]
fn paused_background_unread_grows_after_log_cap() {
    let mut s = state();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::BackgroundTaskStarted {
            task_id: "cap".into(),
            program: "echo".into(),
            args: vec![],
            pid: None,
        }),
    );
    s.background_task_views.insert(
        "cap".into(),
        crate::activity::ActivityView {
            follow: false,
            ..Default::default()
        },
    );
    for _ in 0..2 {
        reduce(
            &mut s,
            Action::Runtime(RuntimeEvent::BackgroundTaskOutput {
                task_id: "cap".into(),
                chunk: format!("{}\n", "x".repeat(70_000)),
            }),
        );
    }
    assert_eq!(s.background_task_views["cap"].unread, 2);
    s.background_task_views.clear();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::BackgroundTaskOutput {
            task_id: "cap".into(),
            chunk: "unopened log\n".into(),
        }),
    );
    assert!(s.background_task_views.is_empty());
}

#[test]
fn long_edits_remain_complete_by_default_and_fold_on_request() {
    let mut s = state();
    for (id, path) in [("first", "first.rs"), ("second", "second.rs")] {
        s.transcript.push_tool_started(
            ToolCallId::new(id),
            "apply_patch".into(),
            serde_json::json!({"path":path}).to_string(),
            false,
            0,
            Some(0),
            None,
        );
        let diff = format!(
            "--- a/{path}\n+++ b/{path}\n@@ -0,0 +1,80 @@\n{}",
            (0..80).map(|n| format!("+{id}_{n}\n")).collect::<String>()
        );
        s.transcript
            .complete_tool(&ToolCallId::new(id), true, "applied".into(), 1, Some(diff));
    }
    s.transcript.push_note("Done.".into());
    assert!(plain(&s).iter().any(|l| l.contains("first_79")));
    assert!(plain(&s).iter().any(|l| l.contains("second_79")));
    let first_header = row_with(&s, "first.rs").unwrap().0;
    assert!(
        s.command_hit_at(100, first_header).is_some(),
        "an edit head is a disclosure row: one click folds the diff"
    );
    let expanded = plain(&s);

    // One click on the head folds the diff to its single stat row.
    let hit = s.command_hit_at(100, first_header).unwrap();
    s.transcript.toggle_call_at(hit.item, hit.call);
    let folded = plain(&s);
    assert!(
        folded
            .iter()
            .any(|l| l.contains("first.rs") && l.contains("+80 −0")),
        "a folded edit is one row with its stats: {folded:?}"
    );
    assert!(
        !folded.iter().any(|l| l.contains("first_0")),
        "its diff rows are gone: {folded:?}"
    );
    assert!(
        folded.iter().any(|l| l.contains("second_79")),
        "a sibling edit keeps its own drawer: {folded:?}"
    );

    // Clicking again restores every row.
    s.transcript.toggle_call_at(hit.item, hit.call);
    assert_eq!(plain(&s), expanded, "one toggle back restores the diff");

    // Ctrl+O owns an edit-only node's drawer too.
    let rows = plain(&s);
    reduce(
        &mut s,
        Action::Key(KeyEvent::new(KeyCode::Char('o'), KeyModifiers::CONTROL)),
    );
    let after = plain(&s);
    assert_ne!(rows, after, "Ctrl+O toggles the latest edit's diff");
    assert!(
        after
            .iter()
            .any(|l| l.contains("second.rs") && l.contains("+80 −0")),
        "the latest edit folded to its stat row: {after:?}"
    );
    reduce(
        &mut s,
        Action::Key(KeyEvent::new(KeyCode::Char('o'), KeyModifiers::CONTROL)),
    );
    assert_eq!(plain(&s), rows, "and one more press restores it");
}

/// A foreground command the runtime hands to the background after its window
/// reported a START, not a result. The row must say so — and must not claim the
/// 15 seconds it spent in the foreground were a successful completion.
#[test]
fn a_handed_off_command_reads_as_running_in_the_background() {
    let mut s = state();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ToolCallStarted {
            id: ToolCallId::new("ho"),
            name: "run_command".into(),
            // No `background: true`: the runtime moved it, the caller did not.
            arguments: r#"{"program":"make","args":["e2e"]}"#.into(),
            parallel: false,
            model_step: None,
            answer_effect: None,
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ToolCallCompleted {
            id: ToolCallId::new("ho"),
            ok: true,
            preview: "moved to the background\ntask_id: t-ho\nstatus: running".into(),
            duration_ms: 15_000,
            applied_diff: None,
            exit_code: None,
            stop: None,
        }),
    );
    open_groups(&mut s);
    let rows = plain(&s);
    let row = rows
        .iter()
        .find(|row| row.contains("make e2e"))
        .unwrap_or_else(|| panic!("row missing: {rows:#?}"));
    assert!(
        row.contains("后台运行"),
        "the handoff is not a finished command: {row}"
    );
    assert!(row.contains('\u{2197}'), "{row}");
    assert!(
        !row.contains('\u{2713}') && !row.contains("已完成"),
        "a start is not a success: {row}"
    );
}

/// BG-01/BG-02 for the handoff: the real result still lands on the same row, so
/// a 15-second command that later succeeds settles to ✓ instead of staying at
/// its start clock forever.
#[test]
fn a_handed_off_command_settles_when_its_task_exits() {
    let mut s = state();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ToolCallStarted {
            id: ToolCallId::new("ho"),
            name: "run_command".into(),
            arguments: r#"{"program":"make","args":["e2e"]}"#.into(),
            parallel: false,
            model_step: None,
            answer_effect: None,
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ToolCallCompleted {
            id: ToolCallId::new("ho"),
            ok: true,
            preview: "moved to the background\ntask_id: t-ho\nstatus: running".into(),
            duration_ms: 15_000,
            applied_diff: None,
            exit_code: None,
            stop: None,
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::BackgroundTaskExited {
            task_id: "t-ho".into(),
            exit_code: Some(0),
            duration_ms: 17_000,
            ok: true,
            stopped: false,
            output: String::new(),
        }),
    );
    open_groups(&mut s);
    let rows = plain(&s);
    let row = rows
        .iter()
        .find(|row| row.contains("make e2e"))
        .unwrap_or_else(|| panic!("row missing: {rows:#?}"));
    assert!(
        row.contains("● ") && !row.contains("后台运行"),
        "the real result replaces the start: {row}"
    );
    assert!(row.contains("17.0s"), "{row}");
}

/// BG-05 in the UI: the runtime observed a readiness signal while the process
/// keeps running. The row says ready-and-running, never completed, and the
/// readiness is a runtime fact, not something this client inferred.
/// Every background lifecycle terminal is a record, never an input-area
/// notice. A task with no row of its own still leaves a conversation record.
#[test]
fn background_lifecycle_terminals_never_raise_an_input_area_notice() {
    let mut s = state();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::BackgroundTaskExited {
            task_id: "t-unseen-stop".into(),
            exit_code: None,
            duration_ms: 900,
            ok: false,
            stopped: true,
            output: String::new(),
        }),
    );
    assert!(s.notification.is_none(), "stopped is not a banner");
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::BackgroundTaskUnknown {
            task_id: "t-unseen-unknown".into(),
            duration_ms: 1_000,
            output: String::new(),
        }),
    );
    assert!(s.notification.is_none(), "unknown is not a banner");
    let rows = plain(&s);
    assert!(
        rows.iter().any(|row| row.contains("无法确认后台任务状态")),
        "an outcome with no row of its own still leaves a conversation record: {rows:#?}"
    );
}

/// BG-05 in the UI: the runtime observed a readiness signal while the process
/// keeps running. The row says ready-and-running, never completed, and the
/// readiness is a runtime fact, not something this client inferred.
#[test]
fn a_ready_background_task_reads_as_ready_and_still_running() {
    let mut s = start_detached("make up", "t-ready");
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::BackgroundTaskReady {
            task_id: "t-ready".into(),
            evidence: "listening on :8080".into(),
            elapsed_ms: 1_400,
        }),
    );
    open_groups(&mut s);
    assert!(
        s.notification.is_none(),
        "readiness is a running fact on the row and strip, never an input-area notice"
    );
    let chrome = s.background_task_labels.get("t-ready").expect("chrome");
    assert!(chrome.is_ready(), "readiness is recorded on the task");
    assert!(chrome.is_running(), "a ready service is NOT a finished one");
    assert_eq!(chrome.ready.as_deref(), Some("listening on :8080"));
    let rows = plain(&s);
    let row = rows
        .iter()
        .find(|row| row.contains("make up"))
        .unwrap_or_else(|| panic!("row missing: {rows:#?}"));
    assert!(row.contains('\u{2713}'), "{row}");
    assert!(row.contains("服务就绪"), "{row}");
    assert!(!row.contains("已完成"), "ready is not completed: {row}");
}

/// BG-03 in the UI: registry output chunks reach the command row that started
/// the task, so the conversation shows the process working without any polling
/// and without opening the jobs page.
#[test]
fn background_output_reaches_the_starting_row() {
    let mut s = start_detached("npm run dev", "t-tail");
    for chunk in ["booting\n", "compiling server\n"] {
        reduce(
            &mut s,
            Action::Runtime(RuntimeEvent::BackgroundTaskOutput {
                task_id: "t-tail".into(),
                chunk: chunk.into(),
            }),
        );
    }
    let rows = plain(&s);
    assert!(
        rows.iter().any(|row| row.contains("compiling server")),
        "the tail is on the row without opening anything: {rows:#?}"
    );
    let block = s
        .transcript
        .items()
        .iter()
        .find_map(|item| match item {
            TranscriptItem::ToolGroup(group) => group.calls.first(),
            _ => None,
        })
        .expect("call");
    assert_eq!(block.output, "booting\ncompiling server\n");
}

/// UI-06: the reader's choice beats the "a live background run is open by
/// default" rule. Closing it must survive the next output chunk.
#[test]
fn a_reader_can_close_a_live_background_run_and_it_stays_closed() {
    let mut s = start_detached("make up", "t-close");
    assert!(
        plain(&s).iter().any(|row| row.contains("make up")),
        "a live background run is open by default"
    );
    // Close it through the same path a click takes.
    let expanded = crate::conversation::build::toggle_process_fold(&mut s, 0);
    assert_eq!(expanded, Some(false), "the receipt owns the toggle");
    assert!(
        !plain(&s).iter().any(|row| row.contains("make up")),
        "the reader closed it"
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::BackgroundTaskOutput {
            task_id: "t-close".into(),
            chunk: "more output\n".into(),
        }),
    );
    assert!(
        !plain(&s).iter().any(|row| row.contains("more output")),
        "new output must not reopen a run the reader closed"
    );
}

/// P1-1: a service that keeps running without a readiness signal must stop
/// holding the page open once it is no longer new — and the reader can still
/// open it by hand, which then stays open.
#[test]
fn a_silent_long_running_task_folds_and_the_reader_can_reopen_it() {
    let mut s = start_detached("make up", "t-silent");
    s.status = RuntimeStatus::Busy;
    // Past the grace window: the aggregate receipt is the default.
    s.elapsed_secs = crate::activity_stream::BACKGROUND_RUN_ATTENTION_SECS + 120;
    let rows = plain(&s);
    assert!(
        rows.iter()
            .any(|row| row.contains("正在执行") || row.contains("执行了")),
        "the receipt still states the run: {rows:#?}"
    );
    assert!(
        !rows
            .iter()
            .any(|row| row.trim_start().starts_with('●') && row.contains("make up")),
        "a silent task is not permanently expanded: {rows:#?}"
    );
    assert_eq!(
        crate::conversation::build::toggle_process_fold(&mut s, 0),
        Some(true),
        "the receipt owns the toggle"
    );
    assert!(
        plain(&s).iter().any(|row| row.contains("make up")),
        "the reader's own open is honored"
    );
}

/// BG-12: a reconnect projects the runtime's own readiness fact. A task the
/// runtime reports without evidence is running, NOT ready — the client never
/// reconstructs readiness from the command line.
#[test]
fn reconcile_carries_readiness_and_never_invents_it() {
    let mut s = state();
    s.status = RuntimeStatus::Busy;
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::BackgroundTasksReconciled {
            tasks: vec![
                leveler_client_protocol::UiActiveBackgroundTask {
                    task_id: "t-ready".into(),
                    program: "make".into(),
                    args: vec!["up".into()],
                    elapsed_ms: 5_000,
                    pid: None,
                    ready_evidence: Some("listening on :8080".into()),
                    lifetime: None,
                },
                leveler_client_protocol::UiActiveBackgroundTask {
                    task_id: "t-silent".into(),
                    program: "npm".into(),
                    args: vec!["run".into(), "dev".into()],
                    elapsed_ms: 5_000,
                    pid: None,
                    ready_evidence: None,
                    lifetime: None,
                },
            ],
        }),
    );
    assert!(
        s.background_task_labels
            .get("t-ready")
            .is_some_and(|chrome| chrome.is_ready())
    );
    let silent = s
        .background_task_labels
        .get("t-silent")
        .expect("silent task");
    assert!(
        silent.is_running() && !silent.is_ready(),
        "no evidence means running, not ready"
    );
}

/// Start a detached command call and its managed task, in the shape the runtime
/// produces: the call completes immediately with a task id and the process
/// keeps running.
fn start_detached(command: &str, task_id: &str) -> AppState {
    let mut s = state();
    let mut parts = command.split(' ');
    let program = parts.next().unwrap_or(command);
    let args: Vec<&str> = parts.collect();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ToolCallStarted {
            id: ToolCallId::new("bg"),
            name: "run_command".into(),
            arguments: serde_json::json!({
                "program": program,
                "args": args,
                "background": true,
            })
            .to_string(),
            parallel: false,
            model_step: None,
            answer_effect: None,
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ToolCallCompleted {
            id: ToolCallId::new("bg"),
            ok: true,
            preview: format!("background task started\ntask_id: {task_id}\nstatus: running"),
            duration_ms: 12,
            applied_diff: None,
            exit_code: Some(0),
            stop: None,
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::BackgroundTaskStarted {
            task_id: task_id.into(),
            program: program.into(),
            args: args.iter().map(|a| a.to_string()).collect(),
            pid: None,
        }),
    );
    s
}
