use std::time::Duration;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use leveler_client_protocol::{MessageId, RuntimeEvent, SessionId, ToolCallId, UiToolTiming};
use leveler_tui::{
    Locale,
    action::Action,
    reducer::reduce,
    state::{AppState, Boot},
    theme::Theme,
};
use ratatui::{Terminal, backend::TestBackend, buffer::Buffer, style::Color};

fn app() -> AppState {
    let mut state = AppState::new(
        Theme::default(),
        Boot {
            session_id: SessionId::new("indicators"),
            user: "tester".into(),
            version: "test".into(),
            show_welcome: false,
            draft_path: None,
            history_path: None,
            context_window: 0,
            locale: Locale::Zh,
            untrusted_config: Vec::new(),
            model_notice: None,
            thinking: None,
        },
    );
    state.live_animation = true;
    state.transcript.push_user("测试执行状态".into());
    state
}

fn event(state: &mut AppState, event: RuntimeEvent) {
    reduce(state, Action::Runtime(event));
}

fn render(state: &mut AppState) -> Buffer {
    let mut terminal = Terminal::new(TestBackend::new(116, 32)).unwrap();
    terminal
        .draw(|frame| leveler_tui::render::render(frame, state))
        .unwrap();
    terminal.backend().buffer().clone()
}

fn compact(frame: &str) -> String {
    frame.replace(' ', "")
}

fn text(buffer: &Buffer) -> String {
    buffer
        .content
        .chunks(buffer.area.width as usize)
        .map(|row| row.iter().map(|cell| cell.symbol()).collect::<String>())
        .collect::<Vec<_>>()
        .join("\n")
}

fn attempt(state: &mut AppState) {
    event(
        state,
        RuntimeEvent::AssistantAttemptReset { message_id: None },
    );
}

fn start(state: &mut AppState, id: &str, command: &str) {
    event(
        state,
        RuntimeEvent::ToolCallStarted {
            id: ToolCallId::new(id),
            name: "run_command".into(),
            arguments: serde_json::json!({"program":"echo", "args":[command]}).to_string(),
            parallel: true,
            model_step: None,
            answer_effect: None,
        },
    );
}

fn timing(state: &mut AppState, id: &str, finished: bool) {
    event(
        state,
        RuntimeEvent::ToolTimingUpdated {
            id: ToolCallId::new(id),
            timing: UiToolTiming {
                clock_id: "clock".into(),
                started_ms: 0,
                elapsed_ms: 200,
                finished,
            },
        },
    );
}

fn settle(state: &mut AppState, id: &str, ok: bool) {
    event(
        state,
        RuntimeEvent::ToolCallCompleted {
            id: ToolCallId::new(id),
            ok,
            duration_ms: 200,
            preview: "result".into(),
            applied_diff: None,
            exit_code: Some(if ok { 0 } else { 1 }),
            stop: None,
        },
    );
}

#[test]
fn processing_follows_attempts_and_yields_to_visible_content() {
    let mut state = app();
    let initial_items = state.transcript.items().len();
    state.motion_clock = Duration::from_secs(12);
    attempt(&mut state);
    event(&mut state, RuntimeEvent::ReasoningStarted);
    state.motion_clock = Duration::from_secs(15);
    let frame = text(&render(&mut state));
    assert_eq!(compact(&frame).matches("处理中…").count(), 1, "{frame}");
    assert!(frame.contains("3s"), "{frame}");
    assert!(!compact(&frame).contains("思考中…"), "{frame}");
    assert_eq!(state.transcript.items().len(), initial_items);
    event(
        &mut state,
        RuntimeEvent::ReasoningDelta {
            delta: "已有推理".into(),
        },
    );
    let frame = text(&render(&mut state));
    assert!(
        compact(&frame).contains("思考中…") && compact(&frame).contains("已有推理"),
        "{frame}"
    );
    assert!(!compact(&frame).contains("处理中…"), "{frame}");
    event(
        &mut state,
        RuntimeEvent::ReasoningCompleted { elapsed_ms: 3000 },
    );

    for id in ["first", "second"] {
        start(&mut state, id, id);
        assert!(!compact(&text(&render(&mut state))).contains("处理中…"));
        settle(&mut state, id, true);
        attempt(&mut state);
        assert_eq!(
            compact(&text(&render(&mut state)))
                .matches("处理中…")
                .count(),
            1
        );
    }
    let message_id = MessageId::new("answer");
    event(
        &mut state,
        RuntimeEvent::AssistantMessageStarted {
            message_id: message_id.clone(),
        },
    );
    event(
        &mut state,
        RuntimeEvent::AssistantTextDelta {
            message_id,
            delta: "最终回答".into(),
        },
    );
    let frame = text(&render(&mut state));
    assert!(compact(&frame).contains("最终回答"), "{frame}");
    assert!(!compact(&frame).contains("处理中…"), "{frame}");

    attempt(&mut state);
    reduce(
        &mut state,
        Action::Key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)),
    );
    assert!(!compact(&text(&render(&mut state))).contains("处理中…"));
    event(&mut state, RuntimeEvent::TurnCancelled);
    assert!(!compact(&text(&render(&mut state))).contains("处理中…"));
}

fn dot_by_command(buffer: &Buffer, command: &str) -> Color {
    let width = buffer.area.width as usize;
    for row in buffer.content.chunks(width) {
        let line: String = row.iter().map(|cell| cell.symbol()).collect();
        if line.contains(command) {
            return row
                .iter()
                .find(|cell| cell.symbol() == "●")
                .unwrap_or_else(|| panic!("no tool dot on {line}"))
                .fg;
        }
    }
    panic!("missing {command} in {}", text(buffer));
}

#[test]
fn only_dispatched_tools_breathe_and_terminal_colors_are_independent() {
    let mut state = app();
    start(&mut state, "one", "first-marker");
    start(&mut state, "two", "second-marker");
    timing(&mut state, "one", false);
    let bright = render(&mut state);
    assert_eq!(
        dot_by_command(&bright, "first-marker"),
        state.theme.status.success
    );
    assert_eq!(
        dot_by_command(&bright, "second-marker"),
        state.theme.text.muted
    );
    state.motion_clock = Duration::from_millis(750);
    let dim = render(&mut state);
    assert_ne!(
        dot_by_command(&dim, "first-marker"),
        dot_by_command(&bright, "first-marker")
    );
    assert_eq!(
        dot_by_command(&dim, "second-marker"),
        state.theme.text.muted
    );
    timing(&mut state, "two", false);
    settle(&mut state, "one", true);
    let mixed = render(&mut state);
    assert_eq!(
        dot_by_command(&mixed, "first-marker"),
        state.theme.status.success
    );
    assert_ne!(
        dot_by_command(&mixed, "second-marker"),
        state.theme.status.success
    );
    settle(&mut state, "two", false);
    reduce(
        &mut state,
        Action::Key(KeyEvent::new(KeyCode::Char('o'), KeyModifiers::CONTROL)),
    );
    let settled = render(&mut state);
    assert_eq!(
        dot_by_command(&settled, "second-marker"),
        state.theme.status.error
    );
    state.motion_clock += Duration::from_millis(750);
    assert_eq!(
        dot_by_command(&render(&mut state), "second-marker"),
        state.theme.status.error
    );
}

#[test]
fn confirmed_tool_stop_is_static_and_does_not_leave_the_processing_row() {
    let mut state = app();
    attempt(&mut state);
    start(&mut state, "stop", "stop-marker");
    timing(&mut state, "stop", false);
    state.motion_clock = Duration::from_millis(750);
    let running = render(&mut state);
    assert!(!compact(&text(&running)).contains("处理中…"));
    event(
        &mut state,
        RuntimeEvent::ToolCallCompleted {
            id: ToolCallId::new("stop"),
            ok: false,
            duration_ms: 200,
            preview: "stopped".into(),
            applied_diff: None,
            exit_code: None,
            stop: Some(leveler_client_protocol::UiCommandStop::Confirmed),
        },
    );
    event(&mut state, RuntimeEvent::TurnCancelled);
    reduce(
        &mut state,
        Action::Key(KeyEvent::new(KeyCode::Char('o'), KeyModifiers::CONTROL)),
    );
    let stopped = render(&mut state);
    assert_eq!(
        dot_by_command(&stopped, "stop-marker"),
        state.theme.text.muted
    );
    assert!(compact(&text(&stopped)).contains("已停止"));
    state.motion_clock += Duration::from_millis(750);
    assert_eq!(stopped, render(&mut state));
}

#[test]
fn resume_restores_live_tool_ink_from_snapshot_timing() {
    let mut state = app();
    let active = |id: &str, timing| {
        serde_json::json!({
            "id": id,
            "name": "run_command",
            "arguments": serde_json::json!({"program": "echo", "args": [id]}).to_string(),
            "elapsed_ms": 2100,
            "model_step": 1,
            "timing": timing,
        })
    };
    let dispatched = serde_json::json!({
        "clock_id": "turn",
        "started_ms": 0,
        "elapsed_ms": 2100,
        "finished": false,
    });
    let snapshot = serde_json::json!({
        "type": "session_opened",
        "session": {
            "id": "indicators",
            "repository": "/repo",
            "goal": "resume",
            "mode": "assisted",
            "status": "running",
            "messages": [],
            "active_tools": [
                active("resumed-a", dispatched.clone()),
                active("resumed-b", dispatched),
                active("resumed-wait", serde_json::Value::Null),
            ],
        },
    });
    event(&mut state, serde_json::from_value(snapshot).unwrap());
    let bright = render(&mut state);
    assert_eq!(
        dot_by_command(&bright, "resumed-a"),
        state.theme.status.success
    );
    assert_eq!(
        dot_by_command(&bright, "resumed-b"),
        state.theme.status.success
    );
    assert_eq!(
        dot_by_command(&bright, "resumed-wait"),
        state.theme.text.muted
    );
    state.motion_clock = Duration::from_millis(750);
    let dim = render(&mut state);
    assert_ne!(
        dot_by_command(&dim, "resumed-a"),
        state.theme.status.success
    );
    assert_eq!(dot_by_command(&dim, "resumed-wait"), state.theme.text.muted);
    assert!(!compact(&text(&dim)).contains("处理中…"));
}
