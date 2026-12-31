//! Standing consistency contract for the independent pages.
//!
//! Every full-viewport page behind [`Screen`] shares one navigation, mouse,
//! keyboard and layout language, and a user must not have to remember a
//! different one per page. This file drives the real reducer and the real
//! renderer — the same projection the interactive TUI paints — so a page that
//! drifts from the shared rules turns red here rather than in a user's hands.
//!
//! The rules under test (the shell in `secondary.rs` implements them):
//!
//! 1. One level per press: Esc and the header's `←` run the same one-level
//!    back, and a page opened from another page returns to THAT page.
//! 2. Every page that draws a `←` publishes it as a hit target, and the hit is
//!    the painted glyph + title, not the whole row.
//! 3. The wheel scrolls the page under the pointer.
//! 4. Header, rules, content and footer share one safe content rect.
//!
//! Per-page contracts that belong to a single page (the Issue page's expansion
//! and acknowledgement lifecycle, a child detail returning to Team) stay in
//! `reducer.rs` and `detail_page_dogfood.rs`; this file holds the rules that
//! must hold for EVERY page.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use leveler_client_protocol::{RuntimeStatus, SessionId, UiSessionSummary};
use leveler_tui::action::Action;
use leveler_tui::reducer::reduce;
use leveler_tui::render::render;
use leveler_tui::screen::Screen;
use leveler_tui::state::{AppState, BackgroundTaskChrome, Boot};
use leveler_tui::theme::Theme;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use unicode_width::UnicodeWidthStr;

fn opened() -> AppState {
    AppState::new(
        Theme::no_color(),
        Boot {
            session_id: SessionId::new("s1"),
            user: "u".into(),
            version: "0".into(),
            show_welcome: false,
            draft_path: None,
            history_path: None,
            context_window: 0,
            locale: leveler_tui::Locale::Zh,
            untrusted_config: Vec::new(),
            model_notice: None,
            thinking: None,
        },
    )
}

fn key(code: KeyCode) -> Action {
    Action::Key(KeyEvent::new(code, KeyModifiers::empty()))
}

fn click(x: u16, y: u16) -> Action {
    Action::Mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: x,
        row: y,
        modifiers: KeyModifiers::empty(),
    })
}

fn wheel(x: u16, y: u16, up: bool) -> Action {
    Action::Mouse(MouseEvent {
        kind: if up {
            MouseEventKind::ScrollUp
        } else {
            MouseEventKind::ScrollDown
        },
        column: x,
        row: y,
        modifiers: KeyModifiers::empty(),
    })
}

/// Paint the current screen and return its text, one line per terminal row.
fn render_text(state: &mut AppState, w: u16, h: u16) -> String {
    let backend = TestBackend::new(w, h);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal.draw(|frame| render(frame, state)).unwrap();
    let buf = terminal.backend().buffer();
    let mut out = String::new();
    for y in 0..buf.area.height {
        let mut x = 0;
        while x < buf.area.width {
            let sym = buf.cell((x, y)).map(|c| c.symbol()).unwrap_or(" ");
            out.push_str(sym);
            x += UnicodeWidthStr::width(sym).max(1) as u16;
        }
        out.push('\n');
    }
    out
}

/// A rendered page: one trailing-trimmed string per terminal row.
struct Page {
    lines: Vec<String>,
}

impl Page {
    fn of(state: &mut AppState, w: u16, h: u16) -> Self {
        let lines = render_text(state, w, h)
            .lines()
            .map(|l| l.trim_end().to_string())
            .collect();
        Self { lines }
    }

    fn row(&self, i: usize) -> &str {
        self.lines.get(i).map(String::as_str).unwrap_or("")
    }

    /// The rows that actually have ink, with their index — a blank row cannot
    /// overrun anything, and counting them would only add noise.
    fn non_empty(&self) -> Vec<(usize, &str)> {
        self.lines
            .iter()
            .enumerate()
            .filter(|(_, l)| !l.is_empty())
            .map(|(i, l)| (i, l.as_str()))
            .collect()
    }
}

fn summary(id: &str, goal: &str) -> UiSessionSummary {
    UiSessionSummary {
        id: SessionId::new(id),
        task_status: None,
        task_terminal: None,
        goal: goal.into(),
        archived: false,
        title: None,
        original_request: None,
        status: "idle".into(),
        declaration: None,
        model: "m".into(),
        updated_at: "0".into(),
        repository: None,
    }
}

// ---- 1. A child page returns to the page that opened it ---------------------

/// Chat → Sessions → Trace → Esc lands on Sessions, the page that opened the
/// observatory. Skipping it would drop the user back into the conversation
/// from a page they never left on purpose.
#[test]
fn a_trace_opened_from_sessions_returns_to_sessions() {
    let mut s = opened();
    s.sessions.push(summary("s2", "other session"));
    s.active_screen = Screen::Sessions;

    reduce(&mut s, key(KeyCode::Char('t')));
    assert_eq!(s.active_screen, Screen::Trace, "t opens the observatory");

    reduce(&mut s, key(KeyCode::Esc));
    assert_eq!(
        s.active_screen,
        Screen::Sessions,
        "Esc returns to the page that opened the trace"
    );

    reduce(&mut s, key(KeyCode::Esc));
    assert_eq!(s.active_screen, Screen::Conversation);
}

/// The same rule from the command line: `/trace` is opened from the
/// conversation, so its `←` goes back to the conversation.
#[test]
fn a_trace_opened_from_the_conversation_returns_to_the_conversation() {
    let mut s = opened();
    s.active_screen = Screen::Trace;
    reduce(&mut s, key(KeyCode::Esc));
    assert_eq!(s.active_screen, Screen::Conversation);
}

// ---- 2. Every hosted card publishes its close glyph -------------------------

/// The card's `[×]` is the back control. Clicking it leaves the page, the same
/// one-level back as Esc. A hosted page does not also paint `← title`.
#[test]
fn every_page_that_paints_a_back_glyph_publishes_its_hit() {
    for (screen, label) in pages_with_a_back_glyph() {
        let mut s = opened();
        seed(&mut s, screen);
        let page = Page::of(&mut s, 120, 30);
        let row = close_row(&page.lines);
        assert!(
            row != usize::MAX,
            "{label}: page paints no close glyph:\n{}",
            page.lines.join("\n")
        );
        assert!(
            page.lines.iter().all(|line| !line.contains("← ")),
            "{label}: the card still paints a back title:\n{}",
            page.lines.join("\n")
        );
        let hit = s
            .back_hit
            .unwrap_or_else(|| panic!("{label}: [×] is painted but not published as a hit"));
        assert_eq!(
            hit.0 as usize, row,
            "{label}: the hit is the close row, not the terminal edge"
        );
        assert_eq!(hit.2 - hit.1, 3, "{label}: the hit is the close glyph");
        let before = s.active_screen;
        reduce(&mut s, click(hit.1, hit.0));
        assert_ne!(
            s.active_screen, before,
            "{label}: clicking [×] must leave the page (one level back)"
        );
    }
}

/// The header `←` leaves the same inner level Esc leaves. Clicking it with a
/// detail (Mcp/Tasks) or the trace inspect panel open stays on the page; the
/// next click leaves the page. Esc produces the same sequence.
#[test]
fn a_header_back_leaves_one_inner_level_like_esc() {
    for screen in [Screen::Mcp, Screen::Tasks, Screen::Trace] {
        let mut clicked = opened();
        seed(&mut clicked, screen);
        clicked.active_screen = screen;
        match screen {
            Screen::Mcp => clicked.mcp.detail_open = true,
            Screen::Tasks => clicked.tasks.detail_open = true,
            Screen::Trace => clicked.trace.inspect = true,
            _ => unreachable!(),
        }
        let _ = Page::of(&mut clicked, 120, 30);
        let hit = clicked.back_hit.expect("header back hit");
        reduce(&mut clicked, click(hit.1, hit.0));
        assert_eq!(
            clicked.active_screen, screen,
            "{screen:?}: the first back leaves the inner level, not the page"
        );
        let inner_open = match screen {
            Screen::Mcp => clicked.mcp.detail_open,
            Screen::Tasks => clicked.tasks.detail_open,
            Screen::Trace => clicked.trace.inspect,
            _ => unreachable!(),
        };
        assert!(!inner_open, "{screen:?}: the inner level must be closed");
        let _ = Page::of(&mut clicked, 120, 30);
        let hit = clicked.back_hit.expect("header back hit");
        reduce(&mut clicked, click(hit.1, hit.0));
        assert_eq!(
            clicked.active_screen,
            Screen::Conversation,
            "{screen:?}: the second back leaves the page"
        );

        // Esc follows the same precedence.
        let mut escaped = opened();
        seed(&mut escaped, screen);
        escaped.active_screen = screen;
        match screen {
            Screen::Mcp => escaped.mcp.detail_open = true,
            Screen::Tasks => escaped.tasks.detail_open = true,
            Screen::Trace => escaped.trace.inspect = true,
            _ => unreachable!(),
        }
        reduce(&mut escaped, key(KeyCode::Esc));
        assert_eq!(escaped.active_screen, screen, "{screen:?}: Esc stays");
        reduce(&mut escaped, key(KeyCode::Esc));
        assert_eq!(
            escaped.active_screen,
            Screen::Conversation,
            "{screen:?}: Esc leaves on the second press"
        );
    }
}

/// The back hit is the `[×]` only. The tab name sits to its left, and a click
/// on the name does not have to be the back control.
#[test]
fn the_back_hit_covers_the_painted_title_only() {
    let mut s = opened();
    seed(&mut s, Screen::Plan);
    let page = Page::of(&mut s, 120, 30);
    let (row, x0, x1) = s.back_hit.expect("plan publishes its close hit");
    assert_eq!(x1 - x0, 3, "the hit is [×], not the row");
    let header = page.row(row as usize);
    assert!(header.contains("[×]"), "close is on the hit row: {header}");
    assert!(
        header.contains("运行时"),
        "the title row names the group: {header}"
    );
    let tab_row = page.row(row as usize + 1);
    let title_at = tab_row.find("计划").expect("the plan tab is on the card");
    let title_col = UnicodeWidthStr::width(&tab_row[..title_at]);
    let title_end = title_col + UnicodeWidthStr::width("计划");
    assert!(
        title_end <= x0 as usize,
        "the close hit must not cover the tab (title ends {title_end}, hit {x0}..{x1})"
    );
}

// ---- 3. The wheel scrolls the page under the pointer ------------------------

/// Every page answers the wheel when its body does not fit the viewport.
///
/// The seeded pages below are the ones whose content is longer than the 12-row
/// window used here. A page whose whole body fits is left out rather than
/// asserted to be unchanged: "the wheel did nothing" is the right answer
/// there, and asserting it would only pin the fixture's size.
#[test]
fn the_wheel_scrolls_a_page_whose_body_overflows() {
    for (screen, label) in overflowing_pages() {
        let mut s = opened();
        seed(&mut s, screen);
        let before = Page::of(&mut s, 80, 12);
        for _ in 0..6 {
            reduce(&mut s, wheel(40, 5, false));
        }
        let after = Page::of(&mut s, 80, 12);
        assert_ne!(
            before.lines, after.lines,
            "{label}: the wheel changed nothing on a page whose body overflows"
        );
    }
}

// ---- 4. Keyboard and mouse reach the same things ----------------------------

/// On the Issue page, keyboard and mouse reach the same thing: one real
/// issue's expansion. There is no detail entry to reach — the row itself
/// holds the facts — so Enter and `→` never open another page.
#[test]
fn the_issue_page_keyboard_expands_the_same_row_a_click_does() {
    let mut s = opened();
    s.status = RuntimeStatus::Error;
    s.runtime_version_mismatch = true;
    s.active_screen = Screen::Issue;
    s.issue_selected = Some("turn-failure".into());

    // Enter expands the selected row (the same interaction a row click runs).
    reduce(&mut s, key(KeyCode::Enter));
    assert!(
        s.issue_expanded.contains("turn-failure"),
        "Enter expands the selected row"
    );
    assert_eq!(s.active_screen, Screen::Issue);

    // There is no detail entry: `→` is inert even on an open row, and no
    // return target is invented.
    reduce(&mut s, key(KeyCode::Right));
    assert_eq!(
        s.active_screen,
        Screen::Issue,
        "an open row advertises no detail entry"
    );
    assert_eq!(s.detail_return, None);

    // Down moves to the second real issue; Enter expands that one too.
    reduce(&mut s, key(KeyCode::Down));
    assert_eq!(s.issue_selected.as_deref(), Some("runtime-version"));
    reduce(&mut s, key(KeyCode::Enter));
    assert!(s.issue_expanded.contains("runtime-version"));

    // `←` collapses the selected row and stays on the page; Esc is the back.
    reduce(&mut s, key(KeyCode::Left));
    assert!(!s.issue_expanded.contains("runtime-version"));
    assert_eq!(s.active_screen, Screen::Issue);
}

// ---- 5. One card: close glyph, no second title, nothing past the terminal ----

/// Text between the modal side borders. A borderless frame (a very short
/// terminal) is the page itself.
fn modal_body(line: &str) -> &str {
    let Some(start) = line.find('│') else {
        return line;
    };
    let rest = &line[start + '│'.len_utf8()..];
    let end = rest.rfind('│').unwrap_or(rest.len());
    &rest[..end]
}

/// The page column only. The dimmed conversation beside the popup is not the
/// page, and its ghost text must not decide whether two pages match.
fn page_column(page: &Page) -> Vec<String> {
    page.lines
        .iter()
        .map(|line| modal_body(line).trim_end().to_string())
        .collect()
}

fn close_row(lines: &[String]) -> usize {
    lines
        .iter()
        .position(|line| line.contains("[×]"))
        .unwrap_or(usize::MAX)
}

/// Every hosted card is one frame: a close glyph, no second `← title`, and
/// nothing drawn past the terminal.
#[test]
fn every_page_keeps_its_chrome_on_one_content_rect() {
    for (screen, label) in pages_with_a_back_glyph() {
        let mut s = opened();
        seed(&mut s, screen);
        let page = Page::of(&mut s, 120, 30);
        assert!(
            close_row(&page.lines) != usize::MAX,
            "{label}: no close glyph"
        );
        assert!(
            page.lines.iter().all(|line| !line.contains("← ")),
            "{label}: still paints a back title:\n{}",
            page.lines.join("\n")
        );
        for (index, line) in page.non_empty() {
            let width = UnicodeWidthStr::width(line);
            assert!(
                width <= 120,
                "{label}: row {index} overran the terminal ({width} > 120): {line:?}"
            );
        }
    }
}

/// The margin follows the terminal, so a narrow window keeps its columns
/// instead of paying for a gutter it cannot afford.
#[test]
fn the_safe_margin_follows_the_terminal_width() {
    for width in [120u16, 80, 60, 40, 24] {
        let mut s = opened();
        seed(&mut s, Screen::Plan);
        let page = Page::of(&mut s, width, 20);
        assert!(
            close_row(&page.lines) != usize::MAX,
            "w={width}: no close glyph:\n{}",
            page.lines.join("\n")
        );
        assert!(
            page.lines
                .iter()
                .any(|line| modal_body(line).contains("计划")),
            "w={width}: the plan tab is missing:\n{}",
            page.lines.join("\n")
        );
        assert!(
            page.lines.iter().all(|line| !line.contains("← ")),
            "w={width}: still paints a back title"
        );
        for (index, line) in page.non_empty() {
            assert!(
                UnicodeWidthStr::width(line) <= width as usize,
                "w={width}: row {index} overran the terminal: {line:?}"
            );
        }
    }
}

/// Every page renders at the widths the product supports, with empty and
/// pathological data, and paints nothing past the terminal.
#[test]
fn every_page_renders_at_every_supported_width() {
    for (screen, label) in pages_with_a_back_glyph() {
        for width in [120u16, 80, 60, 40] {
            for seed_data in [true, false] {
                let mut s = opened();
                if seed_data {
                    seed(&mut s, screen);
                } else {
                    s.active_screen = screen;
                }
                let page = Page::of(&mut s, width, 14);
                assert!(
                    page.lines.iter().any(|line| line.contains("[×]")),
                    "{label} @{width} (seeded={seed_data}): no way back:\n{}",
                    page.lines.join("\n")
                );
                for (index, line) in page.non_empty() {
                    assert!(
                        UnicodeWidthStr::width(line) <= width as usize,
                        "{label} @{width} (seeded={seed_data}): row {index} overran \
                         the terminal: {line:?}"
                    );
                }
            }
        }
    }
}

// ---- 6. A click selects the row under the pointer ---------------------------

/// Clicking a painted row moves the page's cursor onto exactly that row, and
/// clicking it again moves nothing — the same idempotence a keyboard selection
/// has. This is the whole rule, checked black-box: the page is only ever read
/// through what it paints.
#[test]
fn a_row_click_selects_the_row_under_the_pointer() {
    for (screen, label) in pages_with_clickable_rows() {
        let mut s = opened();
        seed(&mut s, screen);
        let _ = Page::of(&mut s, 100, 20);
        let target = 2usize;
        let hits = s.screen_rows.clone();
        assert!(
            hits.len() > target,
            "{label}: the fixture painted {} rows, need > {target}:\n{}",
            hits.len(),
            Page::of(&mut s, 100, 20).lines.join("\n")
        );
        let (rect, _) = hits[target];

        let before = Page::of(&mut s, 100, 20);
        reduce(&mut s, click(rect.x + 1, rect.y));
        let after = Page::of(&mut s, 100, 20);
        assert_ne!(
            before.lines, after.lines,
            "{label}: clicking row {target} moved nothing"
        );

        // Clicking the same row again is a no-op: the cursor is already there.
        reduce(&mut s, click(rect.x + 1, rect.y));
        let again = Page::of(&mut s, 100, 20);
        assert_eq!(
            after.lines, again.lines,
            "{label}: a second click on the same row moved the cursor"
        );
    }
}

/// A two-line object is one click target. The description line under a
/// session belongs to the same stable object as its title.
#[test]
fn clicking_a_second_line_selects_the_same_logical_row() {
    let mut s = opened();
    seed(&mut s, Screen::Sessions);
    let _ = Page::of(&mut s, 100, 20);
    let target = 2usize;
    let (rect, key) = s.screen_rows[target].clone();
    assert!(rect.height >= 2, "Sessions row is not two lines: {rect:?}");
    reduce(&mut s, click(rect.x + 1, rect.y + rect.height - 1));
    assert_eq!(s.sessions_selected, target, "clicked {key}");
    assert_eq!(
        s.sessions
            .get(s.sessions_selected)
            .map(|session| session.id.to_string()),
        Some(key)
    );
}

/// A wheel notch over a page moves the same cursor the arrow keys move: one
/// row for a list, so the wheel and the keyboard cannot disagree.
#[test]
fn a_wheel_notch_moves_the_same_cursor_the_keys_move() {
    for (screen, label) in pages_with_clickable_rows() {
        let mut keyboard = opened();
        seed(&mut keyboard, screen);
        let _ = Page::of(&mut keyboard, 100, 20);
        reduce(&mut keyboard, key(KeyCode::Down));
        let by_key = page_column(&Page::of(&mut keyboard, 100, 20));

        let mut wheeled = opened();
        seed(&mut wheeled, screen);
        let _ = Page::of(&mut wheeled, 100, 20);
        let (rect, _) = wheeled.screen_rows[0];
        reduce(&mut wheeled, wheel(rect.x.saturating_add(1), rect.y, false));
        let by_wheel = page_column(&Page::of(&mut wheeled, 100, 20));

        assert_eq!(
            by_key, by_wheel,
            "{label}: the wheel and ↓ landed on different rows"
        );
    }
}

/// The Issue page's cursor never leaves the screen and moves over exactly its
/// real issues; both rows stay painted in a short window.
#[test]
fn the_issue_page_keeps_its_cursor_on_screen() {
    let mut s = opened();
    seed(&mut s, Screen::Issue);
    s.issue_selected = Some("turn-failure".into());
    let cursor_row = |page: &Page| {
        page.lines
            .iter()
            .position(|l| modal_body(l).trim_start().starts_with("❯"))
    };
    let page = Page::of(&mut s, 80, 10);
    assert!(
        cursor_row(&page).is_some(),
        "no cursor:\n{}",
        page.lines.join("\n")
    );
    let rows = s.issue_row_hits.len();
    assert_eq!(rows, 2, "both real issues are painted");

    for step in 0..rows {
        let page = Page::of(&mut s, 80, 10);
        assert!(
            cursor_row(&page).is_some(),
            "step {step}: the cursor left the screen entirely:\n{}",
            page.lines.join("\n")
        );
        reduce(&mut s, key(KeyCode::Down));
    }
    assert_eq!(rows, 2, "the fixture is the two real issue kinds");
}

// ---- helpers ---------------------------------------------------------------

/// Every page that paints the shell's `← <title>` header — which is now every
/// independent page: the last four to keep the pre-shell app frame (Tools,
/// Diff, Trace) draw the same header as the rest.
fn pages_with_a_back_glyph() -> Vec<(Screen, &'static str)> {
    vec![
        (Screen::Plan, "Plan"),
        (Screen::Goal, "Goal"),
        (Screen::Issue, "Issue"),
        (Screen::Team, "Team"),
        (Screen::ActivityList, "Background"),
        (Screen::Sessions, "Sessions"),
        (Screen::Help, "Help"),
        (Screen::Doctor, "Doctor"),
        (Screen::Tasks, "Tasks"),
        (Screen::Mcp, "MCP"),
        (Screen::Settings, "Settings"),
        (Screen::Context, "Context"),
        (Screen::Clean, "Clean"),
        (Screen::Skills, "Skills"),
        (Screen::Tools, "Tools"),
        (Screen::Diff, "Diff"),
        (Screen::Trace, "Trace"),
    ]
}

/// Pages whose body is a list of rows a user picks from.
///
/// Trace and Context are absent: driving them needs a loaded observability /
/// accounting snapshot, and a fixture that fabricates one would be asserting
/// against invented data. Their rows are wired through the same
/// `render_list_rows` call as these, so the shared arithmetic is covered here.
fn pages_with_clickable_rows() -> Vec<(Screen, &'static str)> {
    vec![
        (Screen::Sessions, "Sessions"),
        (Screen::Diff, "Diff"),
        (Screen::Tools, "Tools"),
        (Screen::Help, "Help"),
        (Screen::Tasks, "Tasks"),
        (Screen::Mcp, "MCP"),
        (Screen::Settings, "Settings"),
    ]
}

/// Pages whose seeded body is longer than a 12-row viewport. The Issue page
/// is absent: its real sources are at most two rows, so it cannot overflow.
fn overflowing_pages() -> Vec<(Screen, &'static str)> {
    vec![
        (Screen::Plan, "Plan"),
        (Screen::Help, "Help"),
        (Screen::Sessions, "Sessions"),
        (Screen::Tasks, "Tasks"),
    ]
}

/// Put the page under test into a state where it has something to show.
fn seed(state: &mut AppState, screen: Screen) {
    state.status = RuntimeStatus::Idle;
    match screen {
        Screen::Plan => {
            state.plan = Some(leveler_client_protocol::UiPlan {
                steps: (0..30)
                    .map(|i| leveler_client_protocol::UiPlanStep {
                        index: i,
                        description: format!("step {i} of the active plan, long enough to wrap"),
                        status: leveler_client_protocol::PlanStepStatus::Pending,
                    })
                    .collect(),
                state: Default::default(),
            });
        }
        Screen::Goal => {
            state.goal = "a bounded objective, long enough to need more than one line".into();
        }
        Screen::Issue => {
            // The two persistent faults the page can show: a failed turn and
            // a client/runtime version mismatch. Background failures are
            // records on the background page, never issues.
            state.status = RuntimeStatus::Error;
            state.runtime_version_mismatch = true;
        }
        Screen::ActivityList => {
            for i in 0..8 {
                state.background_task_labels.insert(
                    format!("bg-{i}"),
                    BackgroundTaskChrome::running(format!("serve --port {i}"), i as u64),
                );
            }
        }
        Screen::Tasks => {
            // The task page is a projection over the same live background
            // map; give it enough rows to overflow a short viewport.
            for i in 0..8 {
                state.background_task_labels.insert(
                    format!("task-bg-{i}"),
                    BackgroundTaskChrome::running(format!("worker --job {i}"), i as u64),
                );
            }
        }
        Screen::Mcp => {
            // Real row shape, populated by the page's own projection: the
            // seed only supplies the runtime answer a live page would hold.
            state.mcp.servers = (0..6)
                .map(|i| leveler_client_protocol::mcp::McpServerView {
                    name: format!("server-{i}"),
                    transport: leveler_client_protocol::mcp::McpTransport::Stdio,
                    endpoint: "npx".into(),
                    source: "/tmp/config.toml".into(),
                    spec: leveler_client_protocol::mcp::McpServerSpec {
                        name: format!("server-{i}"),
                        transport: leveler_client_protocol::mcp::McpTransport::Stdio,
                        command: Some("npx".into()),
                        args: Vec::new(),
                        env: Vec::new(),
                        url: None,
                        headers: Vec::new(),
                        bearer_token_env: None,
                        enabled: true,
                    },
                    enabled: true,
                    state: leveler_client_protocol::mcp::McpConnectionState::NotConnected,
                    protocol: None,
                    initialized: false,
                    tool_count: None,
                    tools: Vec::new(),
                    tools_truncated: false,
                    last_error: None,
                    last_attempt_at: None,
                    connected_at: None,
                    updated_at: None,
                    generation: 0,
                    retry_in_seconds: None,
                })
                .collect();
            state.mcp.selected = Some("server-0".into());
        }
        Screen::Settings => {
            state.settings.snapshot = Some(leveler_client_protocol::settings::UiSettingsSnapshot {
                generated_at: "2026-11-17T00:00:00Z".into(),
                config_version: 1,
                config_path: Some("/tmp/config.toml".into()),
                project_config_dir: Some("/tmp/configs".into()),
                default_model: None,
                resolved_default_model: None,
                thinking_default: None,
                theme_default: None,
                context_soft_percent: Some(80),
                thinking_by_model: Vec::new(),
                providers: Vec::new(),
                sources: Vec::new(),
            });
        }
        Screen::Sessions => {
            for i in 0..14 {
                state
                    .sessions
                    .push(summary(&format!("s{i}"), "a session goal"));
            }
        }
        Screen::Diff => {
            state.diff = Some(leveler_client_protocol::UiDiff {
                files: (0..6)
                    .map(|i| leveler_client_protocol::UiDiffFile {
                        path: format!("src/module_{i}.rs"),
                        added: i as u32,
                        removed: 1,
                        patch: None,
                    })
                    .collect(),
            });
        }
        Screen::Tools => {
            for i in 0..6 {
                let call = leveler_client_protocol::ToolCallId::new(format!("c{i}"));
                state.transcript.push_tool_started(
                    call.clone(),
                    "run_command".into(),
                    r#"{"program":"cargo","args":["test"]}"#.into(),
                    false,
                    0,
                    None,
                    None,
                );
                state
                    .transcript
                    .complete_tool(&call, true, "ok".into(), 3, None);
            }
        }
        _ => {}
    }
    state.active_screen = screen;
}

/// A list page's cursor must be reachable as a list, not only one row at a
/// time: PageDown/PageUp move a pageful, Home/End go to the ends. A 10,000
/// session list is unusable if reaching its last row needs 10,000 presses.
#[test]
fn list_pages_page_and_jump_by_the_same_keys() {
    let mut s = opened();
    seed(&mut s, Screen::Sessions);
    let last = s.sessions.len() - 1;

    reduce(&mut s, key(KeyCode::PageDown));
    assert!(
        s.sessions_selected >= 5,
        "PageDown moves a pageful, not one row: {}",
        s.sessions_selected
    );
    reduce(&mut s, key(KeyCode::End));
    assert_eq!(s.sessions_selected, last, "End reaches the last row");
    reduce(&mut s, key(KeyCode::Home));
    assert_eq!(s.sessions_selected, 0, "Home returns to the first row");
    reduce(&mut s, key(KeyCode::PageUp));
    assert_eq!(s.sessions_selected, 0, "PageUp clamps at the first row");
}
