//! Tool-summary hover and keyboard-focus interaction.
//!
//! The collapsed tool summary is painted without a permanent fold arrow; its
//! affordance appears only on hover or keyboard focus and never changes the
//! projection's wrapping or height.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use leveler_client_protocol::{MessageId, RuntimeEvent, SessionId, ToolCallId, UiSessionSnapshot};
use leveler_tui::action::Action;
use leveler_tui::reducer::reduce;
use leveler_tui::state::{AppState, Boot, WorkbenchFocus};
use leveler_tui::theme::Theme;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;

const W: u16 = 100;
const H: u16 = 30;

fn opened(theme: Theme) -> AppState {
    let mut s = AppState::new(
        theme,
        Boot {
            session_id: SessionId::new("s1"),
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
    s.size = (W, H);
    let snap = UiSessionSnapshot {
        identity: None,
        history: None,
        id: SessionId::new("s1"),
        execution_workspace: None,
        repository: Some("~/x".into()),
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
    s.transcript.push_user("看下当前项目".into());
    s
}

fn user(s: &mut AppState, text: &str) {
    reduce(
        s,
        Action::Runtime(RuntimeEvent::UserMessageAdded {
            message: leveler_client_protocol::UiMessage {
                id: MessageId::new(format!("u-{text}")),
                role: leveler_client_protocol::UiRole::User,
                text: text.into(),
                ordinal: None,
                kind: None,
                images: 0,
                image_refs: Vec::new(),
            },
        }),
    );
}

fn assistant(s: &mut AppState, id: &str) {
    reduce(
        s,
        Action::Runtime(RuntimeEvent::AssistantMessageStarted {
            message_id: MessageId::new(id),
        }),
    );
}

fn read(s: &mut AppState, id: &str, path: &str, step: u32) {
    reduce(
        s,
        Action::Runtime(RuntimeEvent::ToolCallStarted {
            id: ToolCallId::new(id),
            name: "read".into(),
            arguments: format!(r#"{{"path":"{path}"}}"#),
            parallel: false,
            model_step: Some(step),
            answer_effect: None,
        }),
    );
    reduce(
        s,
        Action::Runtime(RuntimeEvent::ToolCallCompleted {
            exit_code: None,
            stop: None,
            id: ToolCallId::new(id),
            ok: true,
            preview: "ok".into(),
            duration_ms: 100,
            applied_diff: None,
        }),
    );
}

fn command(s: &mut AppState, id: &str, program: &str, step: u32, ok: bool) {
    reduce(
        s,
        Action::Runtime(RuntimeEvent::ToolCallStarted {
            id: ToolCallId::new(id),
            name: "run_command".into(),
            arguments: format!(r#"{{"program":"{program}","args":["check"]}}"#),
            parallel: false,
            model_step: Some(step),
            answer_effect: None,
        }),
    );
    reduce(
        s,
        Action::Runtime(RuntimeEvent::ToolCallCompleted {
            exit_code: None,
            stop: None,
            id: ToolCallId::new(id),
            ok,
            preview: if ok { "ok".into() } else { "boom".into() },
            duration_ms: 100,
            applied_diff: None,
        }),
    );
}

/// Two settled, closed phases: each renders one foldable tool summary.
fn two_summaries() -> AppState {
    let mut s = opened(Theme::dark());
    read(&mut s, "r1", "a1.rs", 0);
    read(&mut s, "r2", "a2.rs", 0);
    command(&mut s, "c1", "cargo", 0, true);
    assistant(&mut s, "a1");
    user(&mut s, "再看一个目录");
    read(&mut s, "r3", "b1.rs", 1);
    command(&mut s, "c2", "make", 1, true);
    assistant(&mut s, "a2");
    s
}

fn paint(s: &mut AppState) -> Buffer {
    paint_at(s, W, H)
}

fn paint_at(s: &mut AppState, w: u16, h: u16) -> Buffer {
    let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
    term.draw(|f| leveler_tui::render::render(f, s)).unwrap();
    term.backend().buffer().clone()
}

fn rows(buf: &Buffer) -> Vec<String> {
    let area = buf.area;
    (0..area.height)
        .map(|y| {
            let mut line = String::new();
            let mut x = 0u16;
            while x < area.width {
                let sym = buf.cell((x, y)).map(|c| c.symbol()).unwrap_or(" ");
                line.push_str(sym);
                x += unicode_width::UnicodeWidthStr::width(sym).max(1) as u16;
            }
            line.trim_end().to_string()
        })
        .collect()
}

fn row_with(buf: &Buffer, needle: &str) -> u16 {
    rows(buf)
        .iter()
        .position(|l| l.contains(needle))
        .unwrap_or_else(|| panic!("no row with {needle:?}:\n{}", rows(buf).join("\n"))) as u16
}

fn mouse(kind: MouseEventKind, column: u16, row: u16) -> Action {
    Action::Mouse(MouseEvent {
        kind,
        column,
        row,
        modifiers: KeyModifiers::empty(),
    })
}

fn key(code: KeyCode) -> Action {
    Action::Key(KeyEvent::new(code, KeyModifiers::empty()))
}

fn move_over(s: &mut AppState, needle: &str) -> (u16, u16) {
    let buf = paint(s);
    let row = row_with(&buf, needle);
    let (rx, _, rw, _) = s.conv.rect.expect("conversation rect");
    // The whole row is one hover target, including its right edge.
    let col = rx + rw.saturating_sub(2);
    reduce(s, mouse(MouseEventKind::Moved, col, row));
    (col, row)
}

fn hover_somewhere_else(s: &mut AppState) {
    reduce(s, mouse(MouseEventKind::Moved, 0, 0));
}

fn click(s: &mut AppState, col: u16, row: u16) {
    reduce(s, mouse(MouseEventKind::Down(MouseButton::Left), col, row));
}

fn hover_anywhere_bg(buf: &Buffer, needle: &str, bg: ratatui::style::Color) -> bool {
    let row = row_with(buf, needle);
    (0..buf.area.width).any(|x| buf.cell((x, row)).is_some_and(|cell| cell.bg == bg))
}

#[test]
fn default_summary_has_no_leading_fold_arrow_and_keeps_the_status_dot() {
    let mut s = two_summaries();
    let buf = paint(&mut s);
    let text = rows(&buf).join("\n");
    assert!(
        text.contains("● 读取 2 次 · 执行了 1 个命令"),
        "summary starts with the status dot, not an arrow:\n{text}"
    );
    assert!(
        text.contains("● 读取 1 次 · 执行了 1 个命令"),
        "second summary keeps its text:\n{text}"
    );
    for glyph in ['▸', '▾', '▴'] {
        assert!(
            !text.contains(glyph),
            "no permanent fold arrow before hover/focus ({glyph}):\n{text}"
        );
    }
}

#[test]
fn hover_shows_the_expand_hint_and_row_highlight_and_leave_cleans_up() {
    let theme = Theme::dark();
    let mut s = two_summaries();
    let base = paint(&mut s);
    let base_row = row_with(&base, "● 读取 2 次 · 执行了 1 个命令");
    assert!(
        !hover_anywhere_bg(&base, "● 读取 2 次 · 执行了 1 个命令", theme.surface.hover),
        "default summary is not highlighted"
    );

    move_over(&mut s, "● 读取 2 次 · 执行了 1 个命令");
    let hovered = paint(&mut s);
    let line = rows(&hovered)
        .into_iter()
        .find(|l| l.contains("● 读取 2 次 · 执行了 1 个命令"))
        .expect("summary row");
    assert!(
        line.ends_with("展开 ▾"),
        "hover shows the trailing expand hint: {line:?}"
    );
    assert!(
        !line.contains('▸') && !line.contains("收起"),
        "collapsed hover only offers expand: {line:?}"
    );
    let (rx, _, rw, _) = s.conv.rect.expect("conversation rect");
    let row_y = row_with(&hovered, "● 读取 2 次 · 执行了 1 个命令");
    let mut bad = Vec::new();
    for x in rx..rx + rw {
        let cell = hovered
            .cell((x, row_y))
            .unwrap_or_else(|| panic!("missing cell ({x},{row_y})"));
        // A wide glyph's continuation cell is covered by the glyph; the
        // terminal paints both columns with the glyph's own cell style.
        if x > rx && unicode_width::UnicodeWidthStr::width(hovered[(x - 1, row_y)].symbol()) > 1 {
            continue;
        }
        if cell.bg != theme.surface.hover {
            bad.push((x, cell.symbol().to_string(), cell.bg));
        }
    }
    assert!(
        bad.is_empty(),
        "whole row uses the light hover surface; mismatches: {bad:?}"
    );
    let glyph = (0..hovered.area.width)
        .find_map(|x| {
            hovered
                .cell((x, row_y))
                .filter(|cell| cell.symbol() == "▾")
                .map(|cell| cell.fg)
        })
        .expect("hint glyph cell");
    assert_eq!(
        glyph, theme.text.secondary,
        "hint uses secondary text color"
    );

    // Moving out clears both the hint and the row highlight.
    hover_somewhere_else(&mut s);
    let left = paint(&mut s);
    let line = rows(&left)
        .into_iter()
        .find(|l| l.contains("● 读取 2 次 · 执行了 1 个命令"))
        .expect("summary row");
    assert!(!line.contains("展开"), "hint hidden after leave: {line:?}");
    assert!(
        !hover_anywhere_bg(&left, "● 读取 2 次 · 执行了 1 个命令", theme.surface.hover),
        "highlight cleared after leave"
    );
    assert_eq!(
        row_with(&left, "● 读取 2 次 · 执行了 1 个命令"),
        base_row,
        "leave does not move the row"
    );
}

#[test]
fn hover_does_not_change_wrapping_height_or_scroll() {
    let mut s = two_summaries();
    let before = paint(&mut s);
    let scroll_before = s.conv.scroll;
    let total_before = rows(&before).len();

    move_over(&mut s, "● 读取 2 次 · 执行了 1 个命令");
    let hovered = paint(&mut s);
    let after_full = rows(&paint(&mut s));
    assert_eq!(
        after_full.len(),
        total_before,
        "hover never adds rows to the frame"
    );
    assert_eq!(s.conv.scroll, scroll_before, "hover never scrolls");
    for row in &after_full {
        assert!(
            unicode_width::UnicodeWidthStr::width(row.as_str()) <= W as usize,
            "hovered row overflows {W}: {row:?}"
        );
    }
    // The summary text itself is unchanged before the appended hint.
    let line = rows(&hovered)
        .into_iter()
        .find(|l| l.contains("● 读取 2 次 · 执行了 1 个命令"))
        .expect("summary row");
    assert!(
        line.trim_start()
            .starts_with("● 读取 2 次 · 执行了 1 个命令"),
        "summary text stays intact: {line:?}"
    );
}

#[test]
fn click_toggles_expand_and_collapse_while_hover_stays_independent() {
    let mut s = two_summaries();
    let (col, row) = move_over(&mut s, "● 读取 2 次 · 执行了 1 个命令");
    let hovered = paint(&mut s);
    assert!(
        rows(&hovered)
            .iter()
            .any(|l| l.contains("● 读取 2 次 · 执行了 1 个命令") && l.ends_with("展开 ▾"))
    );
    assert!(!rows(&hovered).iter().any(|l| l.contains("a1.rs")));

    // A click anywhere on the summary row (not on the hint) expands it.
    click(&mut s, col, row);
    let expanded = paint(&mut s);
    let text = rows(&expanded).join("\n");
    assert!(
        text.contains("a1.rs") && text.contains("a2.rs"),
        "click expands the summary details:\n{text}"
    );
    let line = rows(&expanded)
        .into_iter()
        .find(|l| l.contains("● 读取 2 次 · 执行了 1 个命令"))
        .expect("summary row");
    assert!(
        line.ends_with("收起 ▴"),
        "expanded hover offers collapse: {line:?}"
    );

    // Moving out hides the hint but keeps the expanded details.
    hover_somewhere_else(&mut s);
    let left = paint(&mut s);
    let text = rows(&left).join("\n");
    assert!(text.contains("a1.rs"), "expansion survives mouse leave");
    assert!(
        !text.contains("收起") && !text.contains("展开"),
        "no hint after leave:\n{text}"
    );

    // Hovering again shows collapse; a second click folds it back.
    let (col2, row2) = move_over(&mut s, "● 读取 2 次 · 执行了 1 个命令");
    let rehover = paint(&mut s);
    assert!(
        rows(&rehover)
            .iter()
            .any(|l| l.contains("● 读取 2 次 · 执行了 1 个命令") && l.ends_with("收起 ▴"))
    );
    click(&mut s, col2, row2);
    let collapsed = paint(&mut s);
    let text = rows(&collapsed).join("\n");
    assert!(!text.contains("a1.rs"), "second click collapses:\n{text}");
    assert!(
        rows(&collapsed)
            .iter()
            .any(|l| l.contains("● 读取 2 次 · 执行了 1 个命令") && l.ends_with("展开 ▾")),
        "collapsed hover offers expand again:\n{text}"
    );
}

#[test]
fn hovering_different_summaries_switches_and_plain_rows_stay_inert() {
    let theme = Theme::dark();
    let mut s = two_summaries();
    let first = "● 读取 2 次 · 执行了 1 个命令";
    let second = "● 读取 1 次 · 执行了 1 个命令";

    move_over(&mut s, first);
    // Hover the second summary directly with a real Moved event.
    let buf = paint(&mut s);
    let first_line = rows(&buf).into_iter().find(|l| l.contains(first)).unwrap();
    assert!(first_line.ends_with("展开 ▾"), "{first_line:?}");
    let second_row = row_with(&buf, second);
    let (rx, _, rw, _) = s.conv.rect.expect("conversation rect");
    reduce(
        &mut s,
        mouse(MouseEventKind::Moved, rx + rw / 2, second_row),
    );
    let switched = paint(&mut s);
    let lines = rows(&switched);
    let first_line = lines.iter().find(|l| l.contains(first)).unwrap();
    let second_line = lines.iter().find(|l| l.contains(second)).unwrap();
    assert!(
        !first_line.contains("展开") && second_line.ends_with("展开 ▾"),
        "only the row under the pointer is hinted: {first_line:?} / {second_line:?}"
    );
    assert!(
        !hover_anywhere_bg(&switched, first, theme.surface.hover),
        "the old row loses its highlight"
    );

    // A plain, non-expandable row shows no hint and clicking it toggles nothing.
    let plain_row = row_with(&switched, "再看一个目录");
    reduce(&mut s, mouse(MouseEventKind::Moved, rx + 2, plain_row));
    let plain_hover = paint(&mut s);
    assert!(
        !rows(&plain_hover)
            .iter()
            .any(|l| l.contains("展开 ▾") || l.contains("收起 ▴")),
        "a plain row never advertises disclosure:\n{}",
        rows(&plain_hover).join("\n")
    );
    assert!(
        !rows(&plain_hover).iter().any(|l| l.contains("a1.rs")),
        "plain row click cannot expand a summary"
    );
    click(&mut s, rx + 2, plain_row);
    let after_click = paint(&mut s);
    assert!(!rows(&after_click).iter().any(|l| l.contains("a1.rs")));
}

#[test]
fn keyboard_focus_hint_matches_hover_and_ctrl_o_toggles() {
    let mut s = two_summaries();
    let base = paint(&mut s);
    assert!(
        !rows(&base)
            .iter()
            .any(|l| l.contains("展开") || l.contains("收起"))
    );

    // Tab into the Conversation region: the latest summary is the keyboard
    // target, so it gets the same hint and highlight as hover.
    reduce(&mut s, key(KeyCode::Tab));
    assert_eq!(s.workbench_focus, WorkbenchFocus::Conversation);
    let focused = paint(&mut s);
    let lines = rows(&focused);
    let latest = lines
        .iter()
        .find(|l| l.contains("● 读取 1 次 · 执行了 1 个命令"))
        .expect("latest summary");
    assert!(
        latest.ends_with("展开 ▾"),
        "keyboard focus shows the same hint: {latest:?}"
    );
    assert!(
        !lines
            .iter()
            .find(|l| l.contains("● 读取 2 次 · 执行了 1 个命令"))
            .unwrap()
            .contains("展开"),
        "the keyboard target is the latest execution, not every summary"
    );

    // Ctrl+O toggles the focused summary and the hint reflects the state.
    let mut s2 = two_summaries();
    reduce(&mut s2, key(KeyCode::Tab));
    reduce(
        &mut s2,
        Action::Key(KeyEvent::new(KeyCode::Char('o'), KeyModifiers::CONTROL)),
    );
    let toggled = paint(&mut s2);
    let text = rows(&toggled).join("\n");
    assert!(
        text.contains("b1.rs"),
        "Ctrl+O expands the keyboard-focused summary:\n{text}"
    );
    let latest = rows(&toggled)
        .into_iter()
        .find(|l| l.contains("● 读取 1 次 · 执行了 1 个命令"))
        .expect("latest summary");
    assert!(
        latest.ends_with("收起 ▴"),
        "expanded keyboard focus offers collapse: {latest:?}"
    );
    reduce(
        &mut s2,
        Action::Key(KeyEvent::new(KeyCode::Char('o'), KeyModifiers::CONTROL)),
    );
    let folded = paint(&mut s2);
    assert!(!rows(&folded).iter().any(|l| l.contains("b1.rs")));

    // Leaving the region hides the focus hint but keeps the expansion state.
    reduce(&mut s2, key(KeyCode::Tab));
    assert_ne!(s2.workbench_focus, WorkbenchFocus::Conversation);
    let left = paint(&mut s2);
    assert!(
        !rows(&left)
            .iter()
            .any(|l| l.contains("收起 ▴") || l.contains("展开 ▾")),
        "focus hint disappears when the region loses focus:\n{}",
        rows(&left).join("\n")
    );
}

#[test]
fn scroll_clears_hover_and_resize_narrow_hides_the_hint() {
    let theme = Theme::dark();
    let mut s = opened(theme.clone());
    s.transcript.push_user(
        (0..40)
            .map(|i| format!("history line {i}\n"))
            .collect::<String>(),
    );
    read(&mut s, "r1", "a1.rs", 0);
    read(&mut s, "r2", "a2.rs", 0);
    command(&mut s, "c1", "cargo", 0, true);
    assistant(&mut s, "a1");
    s.transcript.push_note(
        (0..6)
            .map(|i| format!("tail line {i}\n"))
            .collect::<String>(),
    );
    leveler_tui::conversation::sync_scroll(&mut s);

    let summary = "● 读取 2 次 · 执行了 1 个命令";
    let (col, row) = move_over(&mut s, summary);
    let hovered = paint(&mut s);
    assert!(
        rows(&hovered)
            .iter()
            .any(|l| l.contains(summary) && l.ends_with("展开 ▾"))
    );
    let before_scroll = s.conv.scroll;
    reduce(&mut s, mouse(MouseEventKind::ScrollUp, col, row));
    assert_ne!(s.conv.scroll, before_scroll, "wheel actually scrolled");
    let after_scroll = paint(&mut s);
    assert!(
        !rows(&after_scroll)
            .iter()
            .any(|l| l.contains("展开 ▾") || l.contains("收起 ▴")),
        "scrolling leaves no stale hover hint:\n{}",
        rows(&after_scroll).join("\n")
    );
    assert!(
        !hover_anywhere_bg(&after_scroll, summary, theme.surface.hover),
        "scrolling leaves no stale hover highlight"
    );

    // The summary moved with the scroll; hovering its new row hits it
    // accurately and shows the hint there (never on the old row).
    let moved_row = row_with(&after_scroll, summary);
    let (rx, _, rw, _) = s.conv.rect.expect("conversation rect");
    reduce(&mut s, mouse(MouseEventKind::Moved, rx + rw / 2, moved_row));
    let rehovered = paint(&mut s);
    assert!(
        rows(&rehovered)
            .iter()
            .any(|l| l.contains(summary) && l.ends_with("展开 ▾")),
        "re-hover follows the summary to its new row:\n{}",
        rows(&rehovered).join("\n")
    );
    assert!(
        hover_anywhere_bg(&rehovered, summary, theme.surface.hover),
        "the moved row gets the hover band"
    );

    // Resizing drops the old hover state and narrows the viewport.
    let mut s2 = two_summaries();
    move_over(&mut s2, summary);
    let wide = paint(&mut s2);
    assert!(
        rows(&wide)
            .iter()
            .any(|l| l.contains(summary) && l.ends_with("展开 ▾"))
    );
    reduce(&mut s2, Action::Resize(30, 20));
    let small = paint_at(&mut s2, 30, 20);
    let text = rows(&small).join("\n");
    assert!(
        !text.contains("展开 ▾"),
        "resize clears the old hover state:\n{text}"
    );
    assert!(
        text.contains("● 读取"),
        "the summary survives the narrow terminal:\n{text}"
    );
    // Hovering in the narrow viewport keeps the summary but hides the hint
    // when it cannot fit.
    let narrow_row = row_with(&small, "● 读取");
    let (rx, _, rw, _) = s2.conv.rect.expect("conversation rect");
    reduce(
        &mut s2,
        mouse(MouseEventKind::Moved, rx + rw.saturating_sub(1), narrow_row),
    );
    let narrow_hover = paint_at(&mut s2, 30, 20);
    let line = rows(&narrow_hover)
        .into_iter()
        .find(|l| l.contains("● 读取"))
        .expect("summary row");
    assert!(
        !line.contains("展开"),
        "narrow viewport hides the trailing hint: {line:?}"
    );
    assert!(
        line.trim_start().starts_with("● 读取"),
        "the summary itself is preserved: {line:?}"
    );
}

#[test]
fn clicking_works_without_mouse_move_events() {
    let mut s = two_summaries();
    let buf = paint(&mut s);
    let row = row_with(&buf, "● 读取 2 次 · 执行了 1 个命令");
    let (rx, _, rw, _) = s.conv.rect.expect("conversation rect");
    assert!(
        !rows(&buf).iter().any(|l| l.contains("展开")),
        "no hover without move events"
    );
    // A terminal that never reports motion still supports click to expand.
    click(&mut s, rx + rw / 2, row);
    let after = paint(&mut s);
    let text = rows(&after).join("\n");
    assert!(
        text.contains("a1.rs") && text.contains("a2.rs"),
        "click toggles expansion without hover support:\n{text}"
    );
    assert!(
        !text.contains("展开") && !text.contains("收起"),
        "no focus/hover hint without move or keyboard focus:\n{text}"
    );
}

#[test]
fn failed_and_running_summaries_keep_lifecycle_rendering_under_hover() {
    let theme = Theme::dark();
    let mut s = opened(theme.clone());
    read(&mut s, "r1", "a1.rs", 0);
    command(&mut s, "c1", "cargo", 0, false);
    assistant(&mut s, "a1");
    let failed = "● 读取 1 次 · 执行了 1 个命令";
    move_over(&mut s, failed);
    let buf = paint(&mut s);
    let line = rows(&buf)
        .into_iter()
        .find(|l| l.contains(failed))
        .expect("failed summary");
    assert!(line.ends_with("展开 ▾"), "{line:?}");
    assert!(
        !line.contains("✗") && !line.contains("失败"),
        "the summary states the group's lifecycle, not the tool failure: {line:?}"
    );
    let row = row_with(&buf, failed);
    let dot = (0..buf.area.width)
        .find_map(|x| buf.cell((x, row)).filter(|c| c.symbol() == "●"))
        .expect("status dot");
    assert_eq!(
        dot.fg, theme.status.success,
        "a finished group keeps its green dot even when a tool failed"
    );

    // Running summary keeps its live label and dot while hovered.
    let mut r = opened(theme);
    reduce(
        &mut r,
        Action::Runtime(RuntimeEvent::ToolCallStarted {
            id: ToolCallId::new("live"),
            name: "read".into(),
            arguments: r#"{"path":"slow.rs"}"#.into(),
            parallel: false,
            model_step: Some(0),
            answer_effect: None,
        }),
    );
    let running = "正在执行 1 项";
    move_over(&mut r, running);
    let live = paint(&mut r);
    let line = rows(&live)
        .into_iter()
        .find(|l| l.contains(running))
        .expect("running summary");
    assert!(line.trim_start().starts_with("● "), "{line:?}");
    assert!(line.contains("读取 1 次"), "{line:?}");
    assert!(line.ends_with("展开 ▾"), "{line:?}");
}

#[test]
fn long_summary_stays_on_one_row_and_hides_the_hint_when_it_cannot_fit() {
    let mut s = opened(Theme::dark());
    for i in 0..12 {
        read(&mut s, &format!("r{i}"), &format!("f{i}.rs"), 0);
    }
    for i in 0..6 {
        command(&mut s, &format!("c{i}"), "cargo", 0, true);
    }
    assistant(&mut s, "a1");
    let summary = "读取 12 次";
    let base = paint(&mut s);
    let base_rows = rows(&base);
    let summary_line = base_rows
        .iter()
        .find(|l| l.contains(summary))
        .expect("summary row");
    assert!(summary_line.contains("执行了 6 个命令"), "{summary_line:?}");

    move_over(&mut s, summary);
    let hovered = paint(&mut s);
    let after_rows = rows(&hovered);
    assert_eq!(
        after_rows.len(),
        base_rows.len(),
        "hover adds no wrapped rows"
    );
    let line = after_rows
        .iter()
        .find(|l| l.contains(summary))
        .expect("summary row");
    assert!(line.ends_with("展开 ▾"), "{line:?}");
    assert_eq!(
        after_rows.iter().filter(|l| l.contains(summary)).count(),
        1,
        "the summary stays one row: {after_rows:?}"
    );

    // In a narrow viewport the summary truncates, the hint is dropped, and
    // the row height stays one.
    reduce(&mut s, Action::Resize(30, 20));
    let narrow = paint_at(&mut s, 30, 20);
    let narrow_rows = rows(&narrow);
    let row = row_with(&narrow, "● ");
    let (rx, _, rw, _) = s.conv.rect.expect("conversation rect");
    reduce(
        &mut s,
        mouse(MouseEventKind::Moved, rx + rw.saturating_sub(1), row),
    );
    let narrow_hover = paint_at(&mut s, 30, 20);
    let line = rows(&narrow_hover)
        .into_iter()
        .find(|l| l.contains("● "))
        .expect("summary row");
    assert!(
        !line.contains("展开"),
        "no room for the trailing hint: {line:?}"
    );
    assert!(
        line.contains('…'),
        "the long summary truncates instead of wrapping: {line:?}"
    );
    assert_eq!(
        rows(&narrow_hover)
            .iter()
            .filter(|l| l.contains("● "))
            .count(),
        1,
        "one summary row even when hovered: {narrow_rows:?}"
    );
}

#[test]
fn english_hover_hint_uses_the_central_i18n_labels() {
    let mut s = two_summaries();
    s.locale = leveler_tui::Locale::En;
    let base = paint(&mut s);
    let row = row_with(&base, "read operations");
    let (rx, _, rw, _) = s.conv.rect.expect("conversation rect");
    reduce(&mut s, mouse(MouseEventKind::Moved, rx + rw / 2, row));
    let hovered = paint(&mut s);
    let line = rows(&hovered)
        .into_iter()
        .find(|l| l.contains("read operations"))
        .expect("english summary");
    assert!(line.ends_with("expand ▾"), "english expand hint: {line:?}");
    assert!(
        line.contains("Ran 1 shell commands"),
        "the summary itself stays English: {line:?}"
    );
    click(&mut s, rx + rw / 2, row);
    let expanded = paint(&mut s);
    let line = rows(&expanded)
        .into_iter()
        .find(|l| l.contains("read operations"))
        .expect("english summary");
    assert!(
        line.ends_with("collapse ▴"),
        "english collapse hint: {line:?}"
    );
}

#[test]
fn text_selection_drag_is_not_broken_by_summary_hover() {
    let mut s = two_summaries();
    let first = "● 读取 2 次 · 执行了 1 个命令";
    move_over(&mut s, first);
    let hovered = paint(&mut s);
    assert!(
        rows(&hovered)
            .iter()
            .any(|l| l.contains(first) && l.ends_with("展开 ▾"))
    );

    // Start and extend a selection on the plain user prompt while the old
    // summary hover is still remembered: the selection owns the pointer.
    let prompt_row = row_with(&hovered, "再看一个目录");
    let (rx, _, _, _) = s.conv.rect.expect("conversation rect");
    let col = rx + 4;
    reduce(
        &mut s,
        mouse(MouseEventKind::Down(MouseButton::Left), col, prompt_row),
    );
    assert!(s.conv.selection.dragging, "click starts a selection");
    reduce(
        &mut s,
        mouse(MouseEventKind::Drag(MouseButton::Left), col + 6, prompt_row),
    );
    let dragging = paint(&mut s);
    let anchor = s.conv.selection.anchor.expect("selection anchor");
    let focus = s.conv.selection.focus.expect("selection focus");
    assert!(focus.col >= anchor.col, "drag extends the selection");
    assert!(
        !rows(&dragging)
            .iter()
            .any(|l| l.contains("展开 ▾") || l.contains("收起 ▴")),
        "selection suppresses the summary hover affordance:\n{}",
        rows(&dragging).join("\n")
    );
    assert!(
        !rows(&dragging).iter().any(|l| l.contains("a1.rs")),
        "the drag did not toggle the summary"
    );
}

#[test]
fn a_mixed_group_receipt_with_an_edit_row_hovers_and_toggles_like_any_summary() {
    let mut s = opened(Theme::dark());
    read(&mut s, "r1", "mixed-read.rs", 0);
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ToolCallStarted {
            id: ToolCallId::new("e1"),
            name: "apply_patch".into(),
            arguments: serde_json::json!({
                "patch": "*** Begin Patch\n*** Update File: edit.rs\n@@\n-old\n+new\n*** End Patch"
            })
            .to_string(),
            parallel: false,
            model_step: Some(0),
            answer_effect: None,
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ToolCallCompleted {
            exit_code: None,
            stop: None,
            id: ToolCallId::new("e1"),
            ok: true,
            preview: "patched".into(),
            duration_ms: 100,
            applied_diff: Some(
                "--- a/edit.rs\n+++ b/edit.rs\n@@ -1,1 +1,1 @@\n-old\n+new\n".into(),
            ),
        }),
    );
    assistant(&mut s, "a1");
    let summary = "读取 1 次";
    let (col, row) = move_over(&mut s, summary);
    let hovered = paint(&mut s);
    let line = rows(&hovered)
        .into_iter()
        .find(|l| l.contains(summary) && l.trim_start().starts_with("● "))
        .expect("mixed receipt summary");
    assert!(line.ends_with("展开 ▾"), "{line:?}");
    click(&mut s, col, row);
    let expanded = paint(&mut s);
    let text = rows(&expanded).join("\n");
    assert!(
        text.contains("mixed-read.rs"),
        "the receipt reveals its member:\n{text}"
    );
    let line = rows(&expanded)
        .into_iter()
        .find(|l| l.contains(summary) && l.trim_start().starts_with("● "))
        .expect("mixed receipt summary");
    assert!(line.ends_with("收起 ▴"), "{line:?}");
    click(&mut s, col, row);
    let folded = paint(&mut s);
    assert!(!rows(&folded).join("\n").contains("mixed-read.rs"));
}
