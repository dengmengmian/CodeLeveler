//! Tool-group summary lifecycle semantics, driven through the REAL reducer and
//! the REAL conversation builder.
//!
//! The collapsed group summary states the group's lifecycle: a finished group
//! is green even when some (or every) tool inside it failed, and the summary
//! never carries a failure count. Each tool's own outcome lives on its detail
//! row: success keeps the green dot, failure keeps the red dot (and a ✗ marker
//! when the terminal has no colour), cancellation and unknown keep their own
//! states. The task's terminal failure stays red.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use leveler_client_protocol::{
    CommandId, MessageId, RuntimeEvent, RuntimeStatus, SessionId, UiCommandStop, UiMessage, UiRole,
    UiSessionSnapshot,
};
use leveler_tui::action::Action;
use leveler_tui::conversation::build::build_conversation_lines_with_hits;
use leveler_tui::conversation::interaction::toggle_fold;
use leveler_tui::reducer::reduce;
use leveler_tui::state::{AppState, Boot};
use leveler_tui::theme::Theme;
use leveler_tui::transcript::{ToolStatus, TranscriptItem};
use ratatui::style::Color;
use ratatui::text::Line;
use serde_json::{Value, json};

const W: usize = 100;

fn app_with(theme: Theme) -> AppState {
    let mut s = AppState::new(
        theme,
        Boot {
            session_id: SessionId::new("summary"),
            user: "u".into(),
            version: "test".into(),
            show_welcome: false,
            draft_path: None,
            history_path: None,
            context_window: 200_000,
            locale: leveler_tui::Locale::Zh,
            untrusted_config: Vec::new(),
            model_notice: None,
            thinking: None,
        },
    );
    let snap = UiSessionSnapshot {
        identity: None,
        history: None,
        id: SessionId::new("summary"),
        execution_workspace: None,
        repository: Some("~/repo".into()),
        task_status: None,
        task_terminal: None,
        goal: "g".into(),
        title: None,
        model: leveler_client_protocol::ModelRef::parse("deepseek/v3"),
        configured_model: None,
        model_switch: None,
        mode: leveler_client_protocol::PermissionProfile::Assisted,
        permission_contract: leveler_client_protocol::PermissionContract::V1,
        branch: Some("main".into()),
        status: "idle".into(),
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
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionOpened { session: snap }),
    );
    s
}

fn app() -> AppState {
    app_with(Theme::dark())
}

fn event(s: &mut AppState, value: Value) {
    reduce(s, Action::Runtime(serde_json::from_value(value).unwrap()));
}

fn user(s: &mut AppState, text: &str) {
    reduce(
        s,
        Action::Runtime(RuntimeEvent::UserMessageAdded {
            message: UiMessage {
                id: MessageId::new("u1"),
                role: UiRole::User,
                text: text.into(),
                ordinal: None,
                kind: None,
                images: 0,
                image_refs: Vec::new(),
            },
        }),
    );
}

fn next_assistant(s: &mut AppState, id: &str) {
    reduce(
        s,
        Action::Runtime(RuntimeEvent::AssistantMessageStarted {
            message_id: MessageId::new(id),
        }),
    );
}

fn start(s: &mut AppState, id: &str, name: &str, args: Value, step: u32, start_ms: u64) {
    event(
        s,
        json!({"type":"tool_call_started","id":id,"name":name,"arguments":args.to_string(),
        "parallel":false,"model_step":step}),
    );
    event(
        s,
        json!({"type":"tool_timing_updated","id":id,"timing":{
            "clock_id":"turn","started_ms":start_ms,"elapsed_ms":0,"finished":false}}),
    );
}

fn finish(s: &mut AppState, id: &str, start_ms: u64, duration_ms: u64, ok: bool, preview: &str) {
    event(
        s,
        json!({"type":"tool_timing_updated","id":id,"timing":{
            "clock_id":"turn","started_ms":start_ms,"elapsed_ms":duration_ms,"finished":true}}),
    );
    event(
        s,
        json!({"type":"tool_call_completed","id":id,"ok":ok,"preview":preview,
        "duration_ms":duration_ms}),
    );
}

fn finish_command(
    s: &mut AppState,
    id: &str,
    start_ms: u64,
    duration_ms: u64,
    ok: bool,
    exit_code: i32,
    preview: &str,
) {
    event(
        s,
        json!({"type":"tool_timing_updated","id":id,"timing":{
            "clock_id":"turn","started_ms":start_ms,"elapsed_ms":duration_ms,"finished":true}}),
    );
    event(
        s,
        json!({"type":"tool_call_completed","id":id,"ok":ok,"preview":preview,
        "duration_ms":duration_ms,"exit_code":exit_code}),
    );
}

fn stop_call(s: &mut AppState, id: &str, stop: UiCommandStop) {
    event(
        s,
        json!({"type":"tool_call_completed","id":id,"ok":false,"preview":"stopped",
        "duration_ms":700,"stop":stop}),
    );
}

fn ctrl_o(s: &mut AppState) {
    reduce(
        s,
        Action::Key(KeyEvent::new(KeyCode::Char('o'), KeyModifiers::CONTROL)),
    );
}

fn plain(line: &Line<'static>) -> String {
    line.spans.iter().map(|s| s.content.as_ref()).collect()
}

fn lines(s: &AppState) -> Vec<Line<'static>> {
    build_conversation_lines_with_hits(s, W).0
}

fn texts(s: &AppState) -> Vec<String> {
    lines(s).iter().map(plain).collect()
}

fn summary_line<'a>(ls: &'a [Line<'static>], needle: &str) -> &'a Line<'static> {
    ls.iter()
        .find(|l| {
            let t = plain(l);
            t.starts_with("● ") && t.contains(needle)
        })
        .unwrap_or_else(|| {
            panic!(
                "no summary containing {needle:?}: {:#?}",
                ls.iter().map(plain).collect::<Vec<_>>()
            )
        })
}

fn member_row<'a>(ls: &'a [Line<'static>], needle: &str) -> &'a Line<'static> {
    ls.iter()
        .find(|l| {
            let t = plain(l);
            t.trim_start().starts_with("● ") && t.contains(needle) && !t.contains(" 次")
        })
        .unwrap_or_else(|| {
            panic!(
                "no member row containing {needle:?}: {:#?}",
                ls.iter().map(plain).collect::<Vec<_>>()
            )
        })
}

fn dot_fg(line: &Line<'static>) -> Option<Color> {
    line.spans
        .iter()
        .find(|s| s.content == "● " || s.content == "●")
        .and_then(|s| s.style.fg)
}

fn tool_group_index(s: &AppState) -> usize {
    s.transcript
        .items()
        .iter()
        .position(|it| matches!(it, TranscriptItem::ToolGroup(_)))
        .expect("a tool group")
}

fn call_index(s: &AppState, id: &str) -> usize {
    let item = tool_group_index(s);
    let TranscriptItem::ToolGroup(group) = &s.transcript.items()[item] else {
        unreachable!()
    };
    group
        .calls
        .iter()
        .position(|c| c.id.as_str() == id)
        .expect("the call")
}

fn assert_no_failure_text(text: &str) {
    assert!(!text.contains("个失败"), "no failure count: {text:?}");
    assert!(!text.contains('✗'), "no failure glyph: {text:?}");
    assert!(!text.contains("失败"), "no failure wording: {text:?}");
}

/// A finished group with successes AND a failed tool: the summary is green,
/// counts reads/searches/commands and the duration, and carries no failure
/// count or failure glyph. Opening it keeps the title identical, and each
/// member row keeps its own real outcome.
#[test]
fn settled_group_summary_is_green_without_failure_stats_and_details_keep_the_failure() {
    let mut s = app();
    user(&mut s, "go");
    start(&mut s, "r1", "read", json!({"path":"a.rs"}), 1, 0);
    finish(&mut s, "r1", 0, 1_000, true, "a\n");
    start(&mut s, "r2", "read", json!({"path":"missing.rs"}), 1, 1_000);
    finish(&mut s, "r2", 1_000, 2_000, false, "no such file");
    start(&mut s, "r3", "read", json!({"path":"b.rs"}), 1, 3_000);
    finish(&mut s, "r3", 3_000, 1_500, true, "b\n");
    start(&mut s, "g1", "grep", json!({"pattern":"x"}), 1, 4_500);
    finish(&mut s, "g1", 4_500, 500, true, "hit\n");
    start(
        &mut s,
        "c1",
        "run_command",
        json!({"program":"cargo","args":["test"]}),
        1,
        5_000,
    );
    finish(&mut s, "c1", 5_000, 3_000, true, "ok");
    next_assistant(&mut s, "a1");

    let ls = lines(&s);
    let summary = summary_line(&ls, "读取 3 次");
    let text = plain(summary);
    assert!(
        text.contains("读取 3 次") && text.contains("搜索 1 次") && text.contains("1 个命令"),
        "counts stay: {text}"
    );
    assert!(text.ends_with(" · 8s"), "duration stays: {text}");
    assert_no_failure_text(&text);
    assert_eq!(
        dot_fg(summary),
        Some(s.theme.status.success),
        "a finished group is green even with a failed tool: {text}"
    );
    assert_eq!(
        summary.style.fg, None,
        "a settled summary is static: {text}"
    );

    // Mouse-style expansion of the group: the title stays identical and each
    // member row keeps its own real outcome (its own detail stays folded).
    let item = tool_group_index(&s);
    assert_eq!(toggle_fold(&mut s, item), Some(true));
    let expanded = lines(&s);
    let opened_summary = summary_line(&expanded, "读取 3 次");
    assert_eq!(
        plain(opened_summary),
        text,
        "expanding does not rewrite the summary"
    );
    assert_eq!(
        dot_fg(opened_summary),
        Some(s.theme.status.success),
        "title colour is the same open and closed"
    );

    let ok_row = member_row(&expanded, "a.rs");
    assert_eq!(
        dot_fg(ok_row),
        Some(s.theme.status.success),
        "a successful member keeps its green dot: {ok_row:?}"
    );
    let failed_row = member_row(&expanded, "missing.rs");
    assert_eq!(
        dot_fg(failed_row),
        Some(s.theme.status.error),
        "a failed member keeps its red dot: {failed_row:?}"
    );
    assert!(
        !plain(failed_row).contains("no such file"),
        "the reason starts behind the member's own fold: {failed_row:?}"
    );

    let failed = call_index(&s, "r2");
    assert_eq!(s.transcript.toggle_call_at(item, failed), Some(true));
    assert!(
        texts(&s).join("\n").contains("no such file"),
        "the failed tool's full error stays reachable"
    );
    assert_eq!(s.transcript.toggle_call_at(item, failed), Some(false));
    assert!(
        !texts(&s).join("\n").contains("no such file"),
        "the failed tool's detail still folds back"
    );

    // Keyboard Ctrl+O opens the group and its details together; the summary
    // keeps the same green title and no failure wording.
    assert_eq!(toggle_fold(&mut s, item), Some(false));
    ctrl_o(&mut s);
    let keyboard = texts(&s).join("\n");
    assert!(keyboard.contains("no such file"), "{keyboard}");
    assert_no_failure_text(&plain(summary_line(&lines(&s), "读取 3 次")));
}

/// Every tool failed: the summary is still green (the group finished) and the
/// member rows are all red.
#[test]
fn all_failed_group_summary_is_green_and_member_rows_stay_red() {
    let mut s = app();
    user(&mut s, "go");
    start(&mut s, "r1", "read", json!({"path":"missing1.rs"}), 1, 0);
    finish(&mut s, "r1", 0, 1_000, false, "no such file");
    start(
        &mut s,
        "r2",
        "read",
        json!({"path":"missing2.rs"}),
        1,
        1_000,
    );
    finish(&mut s, "r2", 1_000, 1_000, false, "permission denied");
    next_assistant(&mut s, "a1");

    let ls = lines(&s);
    let summary = summary_line(&ls, "读取 2 次");
    assert_no_failure_text(&plain(summary));
    assert_eq!(dot_fg(summary), Some(s.theme.status.success));

    let item = tool_group_index(&s);
    assert_eq!(toggle_fold(&mut s, item), Some(true));
    let expanded = lines(&s);
    for path in ["missing1.rs", "missing2.rs"] {
        let row = member_row(&expanded, path);
        assert_eq!(
            dot_fg(row),
            Some(s.theme.status.error),
            "{path} keeps its red dot: {row:?}"
        );
    }
    assert_eq!(
        s.transcript.toggle_call_at(item, call_index(&s, "r2")),
        Some(true)
    );
    assert!(texts(&s).join("\n").contains("permission denied"));
}

/// A group still in flight that already contains a failed tool: the live
/// dynamic dot is kept (not red), no failure count appears, and only when the
/// last call settles does the summary become the static green finish.
#[test]
fn running_group_with_a_failed_tool_keeps_the_live_dot_and_no_failure_stats() {
    let mut s = app();
    user(&mut s, "go");
    start(&mut s, "r1", "read", json!({"path":"missing.rs"}), 1, 0);
    finish(&mut s, "r1", 0, 1_000, false, "no such file");
    start(&mut s, "r2", "read", json!({"path":"slow.rs"}), 1, 1_000);

    let ls = lines(&s);
    let summary = summary_line(&ls, "读取 2 次");
    let text = plain(summary);
    assert!(text.contains("正在执行 1 项"), "{text}");
    assert_no_failure_text(&text);
    assert_eq!(
        summary.style.fg,
        Some(s.theme.status.success),
        "the in-flight dot inherits the live success ink: {text}"
    );
    assert_eq!(
        dot_fg(summary),
        None,
        "the live dot is left unstyled for the viewport animation: {text}"
    );

    finish(&mut s, "r2", 1_000, 2_000, true, "ok");
    next_assistant(&mut s, "a1");
    let ls = lines(&s);
    let summary = summary_line(&ls, "读取 2 次");
    let text = plain(summary);
    assert!(!text.contains("正在执行"), "{text}");
    assert_no_failure_text(&text);
    assert_eq!(summary.style.fg, None, "finished summary is static: {text}");
    assert_eq!(
        dot_fg(summary),
        Some(s.theme.status.success),
        "finished summary is green: {text}"
    );
}

/// An unfinished group that is only queued (not executing) must not be painted
/// as a finished green summary — even when a sibling already failed.
#[test]
fn an_unfinished_group_without_execution_is_not_painted_green() {
    let mut s = app();
    user(&mut s, "go");
    start(&mut s, "r1", "read", json!({"path":"missing.rs"}), 1, 0);
    finish(&mut s, "r1", 0, 1_000, false, "no such file");
    // A second call is announced (queued) but has no execution timing yet.
    event(
        &mut s,
        json!({"type":"tool_call_started","id":"r2","name":"read",
        "arguments":"{\"path\":\"queued.rs\"}","parallel":false,"model_step":1}),
    );

    let ls = lines(&s);
    let summary = summary_line(&ls, "读取 2 次");
    let text = plain(summary);
    assert!(text.contains("正在执行 1 项"), "{text}");
    assert_no_failure_text(&text);
    assert_eq!(
        dot_fg(summary),
        Some(s.theme.text.muted),
        "a queued group keeps its pending muted dot: {text}"
    );
    assert_ne!(dot_fg(summary), Some(s.theme.status.success));
}

/// Cancelled and unknown outcomes keep their own real semantics: cancelled is
/// muted with its ⊘ note, unknown keeps the warning dot with its ? note, and
/// neither gains a failure count or turns red because a sibling failed.
#[test]
fn cancelled_and_unknown_groups_keep_their_lifecycle_semantics() {
    // Cancelled sibling.
    let mut cancelled = app();
    user(&mut cancelled, "go");
    start(&mut cancelled, "r1", "read", json!({"path":"a.rs"}), 1, 0);
    finish(&mut cancelled, "r1", 0, 1_000, true, "ok");
    start(
        &mut cancelled,
        "r2",
        "read",
        json!({"path":"b.rs"}),
        1,
        1_000,
    );
    stop_call(&mut cancelled, "r2", UiCommandStop::Confirmed);
    next_assistant(&mut cancelled, "a1");
    let ls = lines(&cancelled);
    let summary = summary_line(&ls, "读取 2 次");
    let text = plain(summary);
    assert!(text.contains("⊘") && text.contains("已停止"), "{text}");
    assert_no_failure_text(&text);
    assert_eq!(
        dot_fg(summary),
        Some(cancelled.theme.text.muted),
        "a cancelled group keeps its muted dot: {text}"
    );

    // Unknown sibling.
    let mut unknown = app();
    user(&mut unknown, "go");
    start(&mut unknown, "r1", "read", json!({"path":"a.rs"}), 1, 0);
    finish(&mut unknown, "r1", 0, 1_000, true, "ok");
    start(&mut unknown, "r2", "read", json!({"path":"b.rs"}), 1, 1_000);
    stop_call(&mut unknown, "r2", UiCommandStop::Unconfirmed);
    next_assistant(&mut unknown, "a1");
    let ls = lines(&unknown);
    let summary = summary_line(&ls, "读取 2 次");
    let text = plain(summary);
    assert!(text.contains('?') && text.contains("状态未知"), "{text}");
    assert_no_failure_text(&text);
    assert_eq!(
        dot_fg(summary),
        Some(unknown.theme.status.warning),
        "an unknown group keeps its warning dot: {text}"
    );

    // A failure beside an unknown outcome must not override the unknown state.
    let mut mixed = app();
    user(&mut mixed, "go");
    start(&mut mixed, "r1", "read", json!({"path":"missing.rs"}), 1, 0);
    finish(&mut mixed, "r1", 0, 1_000, false, "no such file");
    start(&mut mixed, "r2", "read", json!({"path":"b.rs"}), 1, 1_000);
    stop_call(&mut mixed, "r2", UiCommandStop::Unconfirmed);
    next_assistant(&mut mixed, "a1");
    let ls = lines(&mixed);
    let summary = summary_line(&ls, "读取 2 次");
    assert_no_failure_text(&plain(summary));
    assert_eq!(
        dot_fg(summary),
        Some(mixed.theme.status.warning),
        "unknown semantics survive a failed sibling: {}",
        plain(summary)
    );

    // A failure beside a cancelled outcome must not override the cancelled state.
    let mut mixed = app();
    user(&mut mixed, "go");
    start(&mut mixed, "r1", "read", json!({"path":"missing.rs"}), 1, 0);
    finish(&mut mixed, "r1", 0, 1_000, false, "no such file");
    start(&mut mixed, "r2", "read", json!({"path":"b.rs"}), 1, 1_000);
    stop_call(&mut mixed, "r2", UiCommandStop::Confirmed);
    next_assistant(&mut mixed, "a1");
    let ls = lines(&mixed);
    let summary = summary_line(&ls, "读取 2 次");
    assert_no_failure_text(&plain(summary));
    assert_eq!(
        dot_fg(summary),
        Some(mixed.theme.text.muted),
        "cancelled semantics survive a failed sibling: {}",
        plain(summary)
    );
}

/// In a terminal with no colour, a failed tool row in the expanded detail
/// carries a ✗ marker so it stays identifiable; colour terminals keep the red
/// dot alone and the standalone rows' colours are untouched.
#[test]
fn monochrome_detail_marks_failed_tools_while_colour_mode_keeps_dot_only() {
    let build = |theme: Theme| {
        let mut s = app_with(theme);
        user(&mut s, "go");
        start(&mut s, "r1", "read", json!({"path":"ok.rs"}), 1, 0);
        finish(&mut s, "r1", 0, 1_000, true, "ok");
        start(&mut s, "r2", "read", json!({"path":"missing.rs"}), 1, 1_000);
        finish(&mut s, "r2", 1_000, 1_000, false, "no such file");
        start(
            &mut s,
            "c1",
            "run_command",
            json!({"program":"cargo","args":["test"]}),
            1,
            2_000,
        );
        finish_command(&mut s, "c1", 2_000, 1_000, false, 101, "test failed");
        next_assistant(&mut s, "a1");
        ctrl_o(&mut s);
        s
    };

    let mono = build(Theme::no_color());
    let ls = lines(&mono);
    let summary = summary_line(&ls, "读取 2 次");
    assert_no_failure_text(&plain(summary));
    let ok_row = member_row(&ls, "ok.rs");
    assert!(
        !plain(ok_row).contains('✗'),
        "a successful tool has no failure marker: {ok_row:?}"
    );
    let failed_read = member_row(&ls, "missing.rs");
    assert!(
        plain(failed_read).contains('✗'),
        "no-colour terminals mark the failed tool: {failed_read:?}"
    );
    let failed_command = member_row(&ls, "$ cargo test");
    assert!(
        plain(failed_command).contains('✗'),
        "no-colour terminals mark the failed command: {failed_command:?}"
    );

    let colour = build(Theme::dark());
    let ls = lines(&colour);
    let failed_read = member_row(&ls, "missing.rs");
    assert!(
        !plain(failed_read).contains('✗'),
        "colour mode keeps the dot-only detail row: {failed_read:?}"
    );
    assert_eq!(dot_fg(failed_read), Some(colour.theme.status.error));
}

/// Reopened history goes through the same summary semantics, and the failed
/// tool's reason is still reachable from the restored detail.
#[test]
fn resumed_history_uses_the_same_summary_and_keeps_failure_details() {
    let mut s = app();
    s.status = RuntimeStatus::Idle;
    s.history_query = Some(CommandId::new("history"));
    let events = vec![
        json!({"type":"tool_call_started","id":"a","name":"read","arguments":"{\"path\":\"a.rs\"}"}),
        json!({"type":"tool_call_completed","id":"a","ok":true,"preview":"ok","duration_ms":10}),
        json!({"type":"tool_call_started","id":"b","name":"read","arguments":"{\"path\":\"missing.rs\"}"}),
        json!({"type":"tool_call_completed","id":"b","ok":false,"preview":"no such file","duration_ms":10}),
        json!({"type":"turn_completed"}),
    ];
    let entries: Vec<_> = events
        .into_iter()
        .enumerate()
        .map(|(i, event)| {
            json!({"turn_elapsed_ms": i as u64 * 100, "turn_start": i == 0, "event": event})
        })
        .collect();
    event(
        &mut s,
        json!({"type":"session_history_loaded","query_id":"history","session_id":"summary",
        "entries":entries,"omitted_turns":0}),
    );

    let ls = lines(&s);
    let summary = summary_line(&ls, "读取 2 次");
    assert_no_failure_text(&plain(summary));
    assert_eq!(dot_fg(summary), Some(s.theme.status.success));

    let item = tool_group_index(&s);
    assert_eq!(toggle_fold(&mut s, item), Some(true));
    let ls = lines(&s);
    let failed = member_row(&ls, "missing.rs");
    assert_eq!(dot_fg(failed), Some(s.theme.status.error));
    assert_eq!(
        s.transcript.toggle_call_at(item, call_index(&s, "b")),
        Some(true)
    );
    assert!(texts(&s).join("\n").contains("no such file"));
}

/// The task's own terminal failure keeps its red error row even though the
/// tool-group summary above it is green.
#[test]
fn final_turn_failure_remains_red_while_the_group_summary_stays_green() {
    let mut s = app();
    user(&mut s, "go");
    start(&mut s, "r1", "read", json!({"path":"a.rs"}), 1, 0);
    finish(&mut s, "r1", 0, 1_000, true, "ok");
    start(&mut s, "r2", "read", json!({"path":"missing.rs"}), 1, 1_000);
    finish(&mut s, "r2", 1_000, 1_000, false, "no such file");
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::TurnFailed {
            error: "boom".into(),
            failure: None,
            recovery: None,
        }),
    );

    let ls = lines(&s);
    let summary = summary_line(&ls, "读取 2 次");
    assert_no_failure_text(&plain(summary));
    assert_eq!(dot_fg(summary), Some(s.theme.status.success));
    let failure = ls
        .iter()
        .find(|l| {
            let t = plain(l);
            t.contains("✗ 失败") || t.contains("boom")
        })
        .unwrap_or_else(|| {
            panic!(
                "no final failure row: {:#?}",
                ls.iter().map(plain).collect::<Vec<_>>()
            )
        });
    assert!(
        failure
            .spans
            .iter()
            .any(|sp| sp.style.fg == Some(s.theme.status.error)),
        "the final task failure stays red: {failure:?}"
    );
}

/// The display change never touches the recorded tool facts: status, exit
/// code, preview and the count of failed calls stay exactly as the runtime
/// reported them.
#[test]
fn tool_failure_facts_remain_unchanged() {
    let mut s = app();
    user(&mut s, "go");
    start(&mut s, "r1", "read", json!({"path":"a.rs"}), 1, 0);
    finish(&mut s, "r1", 0, 1_000, true, "ok");
    start(
        &mut s,
        "c1",
        "run_command",
        json!({"program":"cargo","args":["test"]}),
        1,
        1_000,
    );
    finish_command(&mut s, "c1", 1_000, 2_000, false, 101, "error: test failed");
    next_assistant(&mut s, "a1");

    let ls = lines(&s);
    let summary = summary_line(&ls, "读取 1 次");
    assert_no_failure_text(&plain(summary));
    assert_eq!(dot_fg(summary), Some(s.theme.status.success));

    let calls = s.transcript.tool_calls();
    assert_eq!(calls.len(), 2);
    let failed: Vec<_> = calls
        .iter()
        .filter(|c| c.status == ToolStatus::Failed)
        .collect();
    assert_eq!(failed.len(), 1, "the real failure count is still 1");
    assert_eq!(failed[0].id.as_str(), "c1");
    assert_eq!(failed[0].exit_code, Some(101));
    assert_eq!(
        failed[0].preview.as_deref(),
        Some("error: test failed"),
        "the real error text is untouched"
    );
}
