//! The contextual prompt suggestion, end to end.
//!
//! One product contract: a structured `next_step` shows up as ghost text, the
//! real input buffer stays empty, Tab moves the text into the buffer, and only
//! Enter sends it. These tests lock the contract — state, keys, lifecycle and
//! the rendered frame — not the internal field names.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::Terminal;
use ratatui::backend::TestBackend;

use leveler_client_protocol::{
    AnswerEffect, ClientCommand, MessageId, PermissionProfile, RuntimeEvent, RuntimeStatus,
    SessionId, ToolCallId, UiSessionSnapshot,
};
use leveler_tui::action::{Action, Effect, EffectCompletion};
use leveler_tui::reducer::reduce;
use leveler_tui::screen::Screen;
use leveler_tui::state::{AppState, Boot, WorkbenchFocus};
use leveler_tui::suggestion;
use leveler_tui::theme::Theme;
use leveler_tui::transcript::TranscriptItem;
use unicode_segmentation::UnicodeSegmentation;

const NEXT_STEP: &str = "查看 demo-order-01 的里程碑进度";

fn snapshot() -> UiSessionSnapshot {
    UiSessionSnapshot {
        identity: None,
        history: None,
        id: SessionId::new("s1"),
        execution_workspace: None,
        repository: Some("/repo".to_string()),
        task_status: None,
        task_terminal: None,
        goal: "interactive session".to_string(),
        title: None,
        model: leveler_client_protocol::ModelRef::parse("deepseek/v3"),
        configured_model: None,
        model_switch: None,
        mode: PermissionProfile::Assisted,
        permission_contract: leveler_client_protocol::PermissionContract::V1,
        branch: Some("main".to_string()),
        status: "idle".to_string(),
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
    }
}

fn opened() -> AppState {
    let mut s = AppState::new(
        Theme::no_color(),
        Boot {
            session_id: SessionId::new("s1"),
            user: "麻凡".to_string(),
            version: "0.1.0".to_string(),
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
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionOpened {
            session: snapshot(),
        }),
    );
    s
}

#[test]
fn a0_opening_an_empty_session_does_not_request_a_prediction() {
    let mut s = AppState::new(
        Theme::no_color(),
        Boot {
            session_id: SessionId::new("s1"),
            user: "麻凡".to_string(),
            version: "0.1.0".to_string(),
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

    let effects = reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionOpened {
            session: snapshot(),
        }),
    );

    assert_eq!(prediction_requests(&effects), 0);
    assert_eq!(recap_requests(&effects), 0);
}

#[test]
fn a0_empty_session_ignores_a_late_prediction() {
    let mut s = opened();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::PromptSuggestion {
            text: "继续".into(),
        }),
    );

    assert_eq!(s.prompt_suggestion, None);
    assert!(!composer_row(&frame(&mut s, 100, 24)).contains("继续"));
    reduce(&mut s, key(KeyCode::Tab));
    assert!(s.composer.is_empty());
}

fn reopened_with_history() -> AppState {
    let mut s = opened();
    let mut session = snapshot();
    session.messages.push(leveler_client_protocol::UiMessage {
        id: MessageId::new("previous-answer"),
        role: leveler_client_protocol::UiRole::Assistant,
        text: "已创建 PR。".into(),
        ordinal: None,
        kind: None,
        images: 0,
        image_refs: Vec::new(),
    });
    let effects = reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionOpened { session }),
    );
    assert!(effects.iter().any(|effect| matches!(
        effect,
        Effect::Send(ClientCommand::QuerySessionHistory { .. })
    )));
    assert_eq!(prediction_requests(&effects), 0);
    assert!(s.history_query.is_some());
    s
}

fn prediction_requests(effects: &[Effect]) -> usize {
    effects
        .iter()
        .filter(|effect| {
            matches!(
                effect,
                Effect::Send(ClientCommand::RequestPromptSuggestion { .. })
            )
        })
        .count()
}

fn history_response(s: &AppState, empty: bool) -> RuntimeEvent {
    RuntimeEvent::SessionHistoryLoaded {
        query_id: s.history_query.clone(),
        session_id: s.session_id.clone(),
        omitted_turns: 0,
        entries: if empty {
            Vec::new()
        } else {
            // A settled answer has the prose behind it; a bare TurnAnswered is
            // rewritten to NoFinalAnswer by the client's own rule.
            vec![
                leveler_client_protocol::UiHistoryEntry {
                    at: None,
                    turn_elapsed_ms: 100,
                    turn_start: false,
                    event: RuntimeEvent::AssistantMessageStarted {
                        message_id: MessageId::new("history-answer"),
                    },
                },
                leveler_client_protocol::UiHistoryEntry {
                    at: None,
                    turn_elapsed_ms: 200,
                    turn_start: false,
                    event: RuntimeEvent::AssistantTextDelta {
                        message_id: MessageId::new("history-answer"),
                        delta: "已完成。".into(),
                    },
                },
                leveler_client_protocol::UiHistoryEntry {
                    at: None,
                    turn_elapsed_ms: 300,
                    turn_start: false,
                    event: RuntimeEvent::AssistantMessageCompleted {
                        message_id: MessageId::new("history-answer"),
                    },
                },
                leveler_client_protocol::UiHistoryEntry {
                    at: None,
                    turn_elapsed_ms: 400,
                    turn_start: false,
                    event: RuntimeEvent::TurnAnswered,
                },
            ]
        },
    }
}

#[test]
fn restored_history_requests_a_prediction_and_never_invents_a_recap() {
    for empty in [false, true] {
        let mut s = reopened_with_history();
        let response = history_response(&s, empty);
        let effects = reduce(&mut s, Action::Runtime(response.clone()));
        assert_eq!(prediction_requests(&effects), 1, "empty={empty}");
        assert_eq!(
            recap_requests(&effects),
            0,
            "empty={empty}: reopening a conversation the user is looking at does not invent a recap"
        );
        assert!(s.composer.is_empty());
        let again = reduce(&mut s, Action::Runtime(response));
        assert_eq!(prediction_requests(&again), 0);
        assert_eq!(recap_requests(&again), 0);

        reduce(
            &mut s,
            Action::Runtime(RuntimeEvent::PromptSuggestion {
                text: "PR 链接发一下".into(),
            }),
        );
        assert!(composer_row(&frame(&mut s, 100, 24)).contains("› PR 链接发一下"));
        assert!(reduce(&mut s, key(KeyCode::Tab)).is_empty());
        assert_eq!(s.composer.canonical_text(), "PR 链接发一下");
    }
}

/// R5/R6: a review replayed from durable history is projected once, after its
/// turn terminal, and the reducer must NOT ask the runtime to regenerate a
/// review the turn already has. A reconnect used to drop the transient row and
/// re-request it — the visible "review disappears and comes back" flicker.
#[test]
fn a_replayed_review_is_projected_once_and_not_requested_again() {
    let mut s = reopened_with_history();
    let answer = MessageId::new("replayed-answer");
    let event = RuntimeEvent::SessionHistoryLoaded {
        query_id: s.history_query.clone(),
        session_id: s.session_id.clone(),
        omitted_turns: 0,
        entries: vec![
            leveler_client_protocol::UiHistoryEntry {
                at: None,
                turn_elapsed_ms: 0,
                turn_start: true,
                event: RuntimeEvent::UserMessageAdded {
                    message: leveler_client_protocol::UiMessage {
                        id: MessageId::new("replayed-user"),
                        role: leveler_client_protocol::UiRole::User,
                        text: "梳理配置".into(),
                        ordinal: None,
                        kind: None,
                        images: 0,
                        image_refs: Vec::new(),
                    },
                },
            },
            leveler_client_protocol::UiHistoryEntry {
                at: None,
                turn_elapsed_ms: 100,
                turn_start: false,
                event: RuntimeEvent::AssistantMessageStarted {
                    message_id: answer.clone(),
                },
            },
            leveler_client_protocol::UiHistoryEntry {
                at: None,
                turn_elapsed_ms: 200,
                turn_start: false,
                event: RuntimeEvent::AssistantTextDelta {
                    message_id: answer.clone(),
                    delta: "配置已梳理完毕。".into(),
                },
            },
            leveler_client_protocol::UiHistoryEntry {
                at: None,
                turn_elapsed_ms: 300,
                turn_start: false,
                event: RuntimeEvent::AssistantMessageCompleted { message_id: answer },
            },
            leveler_client_protocol::UiHistoryEntry {
                at: None,
                turn_elapsed_ms: 400,
                turn_start: false,
                event: RuntimeEvent::TurnAnswered,
            },
            leveler_client_protocol::UiHistoryEntry {
                at: None,
                turn_elapsed_ms: 500,
                turn_start: false,
                event: RuntimeEvent::AwaySummary {
                    text: "配置已梳理完毕，下一步核对交付顺序。".into(),
                },
            },
        ],
    };
    let effects = reduce(&mut s, Action::Runtime(event));
    assert_eq!(
        recap_requests(&effects),
        0,
        "a turn that already has a review must not ask for another: {effects:?}"
    );
    let recaps: Vec<&str> = s
        .transcript
        .items()
        .iter()
        .filter_map(|item| match item {
            TranscriptItem::AwaySummary(text) => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(recaps, vec!["配置已梳理完毕，下一步核对交付顺序。"]);
    let shown = frame(&mut s, 100, 32);
    assert_eq!(shown.matches("※ 回顾:").count(), 1, "{shown}");
    assert!(
        shown.contains("配置已梳理完毕，下一步核对交付顺序。"),
        "{shown}"
    );
}

#[test]
fn restored_history_does_not_request_a_prediction_after_input_or_while_busy() {
    for guard in [
        "draft",
        "erased",
        "busy",
        "attachment",
        "suggestion",
        "error",
    ] {
        let mut s = reopened_with_history();
        let response = history_response(&s, true);
        match guard {
            "draft" => typed(&mut s, "别的问题"),
            "erased" => {
                typed(&mut s, "x");
                reduce(&mut s, key(KeyCode::Backspace));
            }
            "busy" => {
                reduce(&mut s, Action::Runtime(busy()));
            }
            "attachment" => s.pending_attachments.push(image_attachment()),
            "suggestion" => suggestion::offer(&mut s, NEXT_STEP),
            "error" => s.status = RuntimeStatus::Error,
            _ => unreachable!(),
        }
        let effects = reduce(&mut s, Action::Runtime(response));
        assert_eq!(prediction_requests(&effects), 0, "{guard}");
        assert_eq!(
            recap_requests(&effects),
            0,
            "{guard}: an empty history has no settled turn to attach a review to"
        );
    }
}

#[test]
fn restored_history_requires_the_current_session_and_outstanding_query() {
    for mismatch in ["session", "query", "missing-query"] {
        let mut s = reopened_with_history();
        let mut response = history_response(&s, true);
        if let RuntimeEvent::SessionHistoryLoaded {
            session_id,
            query_id,
            ..
        } = &mut response
        {
            match mismatch {
                "session" => *session_id = SessionId::new("other"),
                "query" => *query_id = Some(leveler_client_protocol::CommandId::generate()),
                "missing-query" => *query_id = None,
                _ => unreachable!(),
            }
        }
        assert_eq!(
            prediction_requests(&reduce(&mut s, Action::Runtime(response))),
            0,
            "{mismatch}"
        );
    }
}

fn key(code: KeyCode) -> Action {
    Action::Key(KeyEvent::new(code, KeyModifiers::empty()))
}

fn shift(code: KeyCode) -> Action {
    Action::Key(KeyEvent::new(code, KeyModifiers::SHIFT))
}

/// The runtime going busy. There is no dedicated `TurnStarted` event: a turn
/// begins the first time the runtime reports work, which is what this is.
fn busy() -> RuntimeEvent {
    RuntimeEvent::AgentActivity {
        label: "分析上下文".to_string(),
        kind: None,
    }
}

fn typed(s: &mut AppState, text: &str) {
    for ch in text.chars() {
        reduce(s, key(KeyCode::Char(ch)));
    }
}

/// Render the real renderer into a terminal buffer and read back both the
/// painted characters and the terminal cursor the frame placed, so assertions
/// are about what a terminal would show, not about view models.
fn draw(state: &mut AppState, w: u16, h: u16) -> (String, (u16, u16)) {
    let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
    term.draw(|f| leveler_tui::render::render(f, state))
        .unwrap();
    let caret = term
        .get_cursor_position()
        .map(|p| (p.x, p.y))
        .unwrap_or((0, 0));
    let buf = term.backend().buffer();
    let mut out = String::new();
    for y in 0..h {
        let mut x = 0u16;
        while x < w {
            let sym = buf.cell((x, y)).map(|c| c.symbol()).unwrap_or(" ");
            out.push_str(sym);
            x += unicode_width::UnicodeWidthStr::width(sym).max(1) as u16;
        }
        out.push('\n');
    }
    (out, caret)
}

fn frame(state: &mut AppState, w: u16, h: u16) -> String {
    draw(state, w, h).0
}

/// The composer row, as painted — the line carrying the `›` prompt.
fn composer_row(screen: &str) -> String {
    screen
        .lines()
        .find(|line| line.contains('›'))
        .unwrap_or_default()
        .trim_end()
        .to_string()
}

fn image_attachment() -> leveler_client_protocol::AttachmentRef {
    leveler_client_protocol::AttachmentRef {
        id: leveler_client_protocol::AttachmentId::new("a1"),
        kind: leveler_client_protocol::AttachmentKind::Image,
        name: "clipboard.png".to_string(),
        mime_type: "image/png".to_string(),
        size_bytes: 1024,
        sha256: "0".repeat(64),
        width: Some(64),
        height: Some(64),
        source_path: None,
        preview_path: None,
    }
}

/// Complete a turn whose `update_goal` carried `status` and `next_step`.
fn goal_turn(s: &mut AppState, status: &str, next_step: Option<&str>) {
    let mut args = serde_json::json!({ "status": status, "summary": "阶段一已经完成。" });
    if let Some(step) = next_step {
        args["next_step"] = serde_json::Value::String(step.to_string());
    }
    goal_turn_with_args(s, args, true);
}

fn goal_turn_with_args(s: &mut AppState, args: serde_json::Value, ok: bool) {
    let status = args
        .get("status")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("");
    // A delivered goal completion has the answer behind it. Without one the
    // TUI's own rule rewrites the terminal to NoFinalAnswer, which is a
    // different (and non-completing) state.
    if ok && status == "complete" {
        // Unique per turn: a repeated id would attach the second turn's text
        // to the first turn's already-finished block.
        let answer = MessageId::new(format!("goal-answer-{}", s.transcript.items().len()));
        reduce(
            s,
            Action::Runtime(RuntimeEvent::AssistantMessageStarted {
                message_id: answer.clone(),
            }),
        );
        reduce(
            s,
            Action::Runtime(RuntimeEvent::AssistantTextDelta {
                message_id: answer.clone(),
                delta: "任务已完成。".into(),
            }),
        );
        reduce(
            s,
            Action::Runtime(RuntimeEvent::AssistantMessageCompleted { message_id: answer }),
        );
    }
    let id = ToolCallId::new("goal");
    reduce(
        s,
        Action::Runtime(RuntimeEvent::ToolCallStarted {
            id: id.clone(),
            name: "update_goal".into(),
            arguments: args.to_string(),
            parallel: false,
            model_step: None,
            answer_effect: Some(AnswerEffect::Bookkeeping),
        }),
    );
    reduce(
        s,
        Action::Runtime(RuntimeEvent::ToolCallCompleted {
            exit_code: None,
            stop: None,
            id,
            ok,
            preview: "目标已更新".into(),
            duration_ms: 10,
            applied_diff: None,
        }),
    );
    let reason = args
        .get("summary")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("目标已终止")
        .to_string();
    match (ok, status) {
        (true, "complete") => reduce(s, Action::Runtime(RuntimeEvent::TurnCompleted)),
        (true, "blocked") => reduce(s, Action::Runtime(RuntimeEvent::TurnBlocked { reason })),
        (true, "yield") => reduce(s, Action::Runtime(RuntimeEvent::TurnYielded { reason })),
        // A refused or non-terminal call leaves the turn as an ordinary
        // completed turn; it carries no structured recap either way.
        _ => reduce(s, Action::Runtime(RuntimeEvent::TurnCompleted)),
    };
}

/// A turn that ends on plain prose — no structured next step anywhere.
fn prose_turn(s: &mut AppState, text: &str) {
    let id = MessageId::new("m1");
    reduce(
        s,
        Action::Runtime(RuntimeEvent::AssistantMessageStarted {
            message_id: id.clone(),
        }),
    );
    reduce(
        s,
        Action::Runtime(RuntimeEvent::AssistantTextDelta {
            message_id: id.clone(),
            delta: text.into(),
        }),
    );
    reduce(
        s,
        Action::Runtime(RuntimeEvent::AssistantMessageCompleted { message_id: id }),
    );
    reduce(s, Action::Runtime(RuntimeEvent::TurnCompleted));
}

fn recap_requests(effects: &[Effect]) -> usize {
    effects
        .iter()
        .filter(|effect| {
            matches!(
                effect,
                Effect::Send(ClientCommand::RequestAwaySummary { .. })
            )
        })
        .count()
}

#[test]
fn a_finished_answer_requests_only_a_suggestion_when_the_user_is_still_viewing() {
    let mut s = opened();
    s.transcript.push_user("清理 .gitignore".into());
    let id = MessageId::new("m-both");
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::AssistantMessageStarted {
            message_id: id.clone(),
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::AssistantTextDelta {
            message_id: id.clone(),
            delta: "忽略规则已经提交。".into(),
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::AssistantMessageCompleted { message_id: id }),
    );

    let effects = reduce(&mut s, Action::Runtime(RuntimeEvent::TurnAnswered));

    assert_eq!(prediction_requests(&effects), 1);
    assert_eq!(
        recap_requests(&effects),
        0,
        "a user who watched the turn on screen needs no separate recap request"
    );
    assert!(!s.away_summary_pending);
    assert!(s.composer.is_empty());
}

fn finished_prose_turn(s: &mut AppState, text: &str) -> Vec<Effect> {
    let id = MessageId::new("m-away");
    reduce(
        s,
        Action::Runtime(RuntimeEvent::AssistantMessageStarted {
            message_id: id.clone(),
        }),
    );
    reduce(
        s,
        Action::Runtime(RuntimeEvent::AssistantTextDelta {
            message_id: id.clone(),
            delta: text.into(),
        }),
    );
    reduce(
        s,
        Action::Runtime(RuntimeEvent::AssistantMessageCompleted { message_id: id }),
    );
    reduce(s, Action::Runtime(RuntimeEvent::TurnCompleted))
}

fn ctrl_key(ch: char) -> Action {
    Action::Key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::CONTROL))
}

#[test]
fn leaving_the_conversation_during_a_turn_requests_one_recap_on_return() {
    let mut s = opened();
    reduce(&mut s, Action::Runtime(busy()));
    // Ctrl+T opens the Tools page while the turn is running.
    let effects = reduce(&mut s, ctrl_key('t'));
    assert!(effects.is_empty());
    assert_eq!(s.active_screen, Screen::Tools);
    assert!(s.away_during_turn, "the user left while the turn ran");

    // The turn finishes while the recap row would be hidden: no suggestion
    // (not on the conversation page), no recap call yet.
    let effects = finished_prose_turn(&mut s, "后台构建已经完成。");
    assert_eq!(prediction_requests(&effects), 0);
    assert_eq!(recap_requests(&effects), 0);
    assert!(s.recap_pending_until_visible);
    assert!(!s.away_summary_pending);

    // Returning to the conversation asks for the recap now.
    let effects = reduce(&mut s, ctrl_key('t'));
    assert_eq!(s.active_screen, Screen::Conversation);
    assert_eq!(recap_requests(&effects), 1);
    assert!(s.away_summary_pending);
    assert!(!s.recap_pending_until_visible);

    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::AwaySummary {
            text: "AWAY-RECAP 后台构建已完成".into(),
        }),
    );
    assert!(s.transcript.items().iter().any(|item| {
        matches!(item, TranscriptItem::AwaySummary(text) if text.contains("AWAY-RECAP"))
    }));

    // Leaving and coming back with nothing new does not request again.
    reduce(&mut s, ctrl_key('t'));
    let effects = reduce(&mut s, ctrl_key('t'));
    assert_eq!(recap_requests(&effects), 0);
}

#[test]
fn returning_to_a_session_left_busy_requests_one_recap_of_its_finished_work() {
    let mut s = opened();
    reduce(&mut s, Action::Runtime(busy()));
    let mut other = snapshot();
    other.id = SessionId::new("s2");
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionOpened { session: other }),
    );
    assert_eq!(
        s.left_busy_session.as_ref().map(SessionId::as_str),
        Some("s1"),
        "leaving a running session records that its work may finish unseen"
    );
    // Returning to s1 opens its history; the last settled turn is a recap
    // candidate the user did not watch.
    let mut back = snapshot();
    back.messages.push(leveler_client_protocol::UiMessage {
        id: MessageId::new("previous-answer"),
        role: leveler_client_protocol::UiRole::Assistant,
        text: "已完成。".into(),
        ordinal: None,
        kind: None,
        images: 0,
        image_refs: Vec::new(),
    });
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionOpened { session: back }),
    );
    let response = history_response(&s, false);
    let effects = reduce(&mut s, Action::Runtime(response));
    assert_eq!(
        recap_requests(&effects),
        1,
        "returning to the session whose turn ran while away owes one recap"
    );
    assert!(s.left_busy_session.is_none());
}

#[test]
fn a_structured_goal_recap_is_not_followed_by_another_recap_request() {
    let mut s = opened();
    let effects = {
        let answer = MessageId::new("structured-recap-answer");
        reduce(
            &mut s,
            Action::Runtime(RuntimeEvent::AssistantMessageStarted {
                message_id: answer.clone(),
            }),
        );
        reduce(
            &mut s,
            Action::Runtime(RuntimeEvent::AssistantTextDelta {
                message_id: answer.clone(),
                delta: "阶段一已经完成。".into(),
            }),
        );
        reduce(
            &mut s,
            Action::Runtime(RuntimeEvent::AssistantMessageCompleted { message_id: answer }),
        );
        let args = serde_json::json!({
            "status": "complete",
            "summary": "阶段一已经完成。",
            "next_step": NEXT_STEP,
        });
        let id = ToolCallId::new("goal");
        reduce(
            &mut s,
            Action::Runtime(RuntimeEvent::ToolCallStarted {
                id: id.clone(),
                name: "update_goal".into(),
                arguments: args.to_string(),
                parallel: false,
                model_step: None,
                answer_effect: Some(AnswerEffect::Bookkeeping),
            }),
        );
        reduce(
            &mut s,
            Action::Runtime(RuntimeEvent::ToolCallCompleted {
                exit_code: None,
                stop: None,
                id,
                ok: true,
                preview: "目标已更新".into(),
                duration_ms: 10,
                applied_diff: None,
            }),
        );
        reduce(&mut s, Action::Runtime(RuntimeEvent::TurnCompleted))
    };

    assert_eq!(recap_requests(&effects), 0);
    assert_eq!(s.prompt_suggestion.as_deref(), Some(NEXT_STEP));
    assert!(!s.away_summary_pending);
}

#[test]
fn typing_does_not_drop_the_turn_recap() {
    let mut s = opened();
    s.away_summary_pending = true;
    typed(&mut s, "处理吧");

    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::AwaySummary {
            text: "忽略规则已提交，下一步决定是否清理仍被跟踪的文件。".into(),
        }),
    );

    assert!(s.transcript.items().iter().any(|item| {
        matches!(item, TranscriptItem::AwaySummary(text) if text.contains("忽略规则已提交"))
    }));
}

#[test]
fn away_summary_is_rendered_as_muted_recap_chrome() {
    let mut s = opened();
    s.away_summary_pending = true;
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::AwaySummary {
            text: "已完成配置梳理，下一步修复覆盖顺序。".into(),
        }),
    );

    let shown = frame(&mut s, 100, 28);
    assert!(
        shown.contains("※ 回顾: 已完成配置梳理，下一步修复覆盖顺序。"),
        "{shown}"
    );
}

/// The delivery confirmation is a snapshot taken as the command was admitted.
/// It can reach the client after the turn it started has already settled; the
/// older status it carries must not reopen the turn, and it must not cancel the
/// recap the settled turn just asked for.
#[test]
fn a_late_command_confirmation_cannot_reopen_a_settled_turn() {
    let mut s = opened();
    s.composer.replace("整理忽略规则");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    let command_id = match effects.as_slice() {
        [Effect::Submit { command_id, .. }] => command_id.clone(),
        other => panic!("expected one Submit, got {other:?}"),
    };
    s.transcript.push_user("整理忽略规则".into());
    let message_id = MessageId::new("m-answer");
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::AssistantMessageStarted {
            message_id: message_id.clone(),
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::AssistantTextDelta {
            message_id: message_id.clone(),
            delta: "忽略规则已经提交。".into(),
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::AssistantMessageCompleted { message_id }),
    );
    // The user left the conversation while the turn ran and came back for
    // its end: that turn owes a recap.
    s.away_during_turn = true;
    let effects = reduce(&mut s, Action::Runtime(RuntimeEvent::TurnAnswered));
    assert_eq!(recap_requests(&effects), 1);
    assert!(s.away_summary_pending);

    // Captured at admission (`running`), delivered once the turn has settled.
    let mut confirmed = snapshot();
    confirmed.status = "running".into();
    confirmed.last_sequence = Some(1);
    reduce(
        &mut s,
        Action::EffectCompleted(EffectCompletion::SubmissionDelivered {
            command_id,
            snapshot: Some(Box::new(confirmed)),
        }),
    );

    assert_eq!(
        s.status,
        RuntimeStatus::Idle,
        "a snapshot older than the settled turn cannot make it busy again"
    );
    assert!(
        s.away_summary_pending,
        "nor cancel the recap the settled turn asked for"
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::AwaySummary {
            text: "RECAP-ROW: 回顾已跟上最新一轮".into(),
        }),
    );
    assert!(s.transcript.items().iter().any(|item| {
        matches!(item, TranscriptItem::AwaySummary(text) if text.contains("RECAP-ROW"))
    }));
}

#[test]
fn late_away_summary_does_not_interrupt_new_user_input() {
    let mut s = opened();
    s.away_summary_pending = true;
    reduce(&mut s, Action::Runtime(busy()));

    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::AwaySummary {
            text: "这条过期回顾不应出现".into(),
        }),
    );

    assert!(!s.transcript.items().iter().any(
        |item| matches!(item, TranscriptItem::AwaySummary(text) if text.contains("过期回顾"))
    ));
}

fn with_suggestion() -> AppState {
    let mut s = opened();
    goal_turn(&mut s, "complete", Some(NEXT_STEP));
    assert!(
        suggestion::is_visible(&s),
        "fixture must start with a visible ghost"
    );
    s
}

// ---- A. where the suggestion comes from ------------------------------------

#[test]
fn summary_only_recap_is_visible_without_a_next_step_or_ghost() {
    for status in ["complete", "blocked"] {
        for next_step in [
            None,
            Some(serde_json::json!("  \n  ")),
            Some(serde_json::Value::Null),
            Some(serde_json::json!(42)),
        ] {
            let mut s = opened();
            let mut args = serde_json::json!({ "status": status, "summary": "阶段一已经完成。" });
            if let Some(step) = &next_step {
                args["next_step"] = step.clone();
            }
            goal_turn_with_args(&mut s, args, true);

            if status == "blocked" {
                // The blocked terminal is the account; a separate recap would
                // repeat it.
                assert!(
                    !has_recap(&s),
                    "blocked must not repeat its summary in a recap: {next_step:?}"
                );
            } else {
                assert!(
                    matches!(
                        s.transcript.items().last(),
                        Some(TranscriptItem::Recap(block))
                            if block.summary.as_deref() == Some("阶段一已经完成。")
                    ),
                    "summary must produce a recap for {status} with {next_step:?}"
                );
            }
            let expected = if status == "blocked" {
                Some("继续")
            } else {
                None
            };
            assert_eq!(s.prompt_suggestion.as_deref(), expected);
            assert!(s.composer.is_empty());
            let text = frame(&mut s, 100, 24);
            assert!(text.contains("阶段一已经完成。"), "{text}");
            assert!(!text.contains("下一步"), "{text}");
        }
    }
}

#[test]
fn next_step_only_recap_keeps_the_real_next_step_and_ghost() {
    let mut s = opened();
    goal_turn_with_args(
        &mut s,
        serde_json::json!({ "status": "complete", "next_step": NEXT_STEP }),
        true,
    );
    assert!(matches!(
        s.transcript.items().last(),
        Some(TranscriptItem::Recap(_))
    ));
    assert_eq!(s.prompt_suggestion.as_deref(), Some(NEXT_STEP));
    let text = frame(&mut s, 100, 24);
    assert!(text.contains("回顾: 模型建议下一步："), "{text}");
    assert!(text.contains(NEXT_STEP), "{text}");
}

#[test]
fn recap_requires_nonempty_structured_content_and_a_successful_terminal_goal() {
    for (args, ok) in [
        (serde_json::json!({ "status": "complete" }), true),
        (
            serde_json::json!({ "status": "complete", "summary": "  \n ", "next_step": " " }),
            true,
        ),
        (
            serde_json::json!({ "status": "active", "summary": "仍在进行。" }),
            true,
        ),
        (
            serde_json::json!({ "status": "complete", "summary": "实现已完成。" }),
            false,
        ),
    ] {
        let mut s = opened();
        goal_turn_with_args(&mut s, args, ok);
        assert!(
            !s.transcript
                .items()
                .iter()
                .any(|item| matches!(item, TranscriptItem::Recap(_)))
        );
        assert_eq!(s.prompt_suggestion, None);
        let text = frame(&mut s, 100, 24);
        assert!(!text.contains("回顾:"), "{text}");
    }
}

#[test]
fn a1_complete_goal_with_next_step_offers_a_ghost_and_leaves_the_buffer_empty() {
    let mut s = opened();
    goal_turn(&mut s, "complete", Some(NEXT_STEP));

    assert_eq!(s.prompt_suggestion.as_deref(), Some(NEXT_STEP));
    assert!(s.composer.is_empty(), "the ghost is never buffer content");
    assert_eq!(s.composer.canonical_text(), "");
    assert!(suggestion::is_visible(&s));
}

#[test]
fn a2_blocked_goal_offers_the_runtime_continuation_not_the_models_advice() {
    let mut s = opened();
    goal_turn(&mut s, "blocked", Some("补上缺失的凭据再继续"));

    // The model's next step belongs to the recap; the offered input is the
    // runtime's continuation.
    assert_eq!(s.prompt_suggestion.as_deref(), Some("继续"));
    assert!(s.composer.is_empty());
}

#[test]
fn a3_incomplete_turn_without_a_next_step_falls_back_to_localized_continue() {
    let mut s = opened();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::TurnIncomplete {
            reason: "本轮资源窗口已用完".into(),
        }),
    );
    assert_eq!(s.prompt_suggestion.as_deref(), Some("继续"));

    let mut en = AppState::new(
        Theme::no_color(),
        Boot {
            session_id: SessionId::new("s1"),
            user: "ma".to_string(),
            version: "0.1.0".to_string(),
            show_welcome: false,
            draft_path: None,
            history_path: None,
            context_window: 200_000,
            locale: leveler_tui::Locale::En,
            untrusted_config: Vec::new(),
            model_notice: None,
            thinking: None,
        },
    );
    reduce(
        &mut en,
        Action::Runtime(RuntimeEvent::SessionOpened {
            session: snapshot(),
        }),
    );
    reduce(
        &mut en,
        Action::Runtime(RuntimeEvent::TurnIncomplete {
            reason: "budget exhausted".into(),
        }),
    );
    assert_eq!(
        en.prompt_suggestion.as_deref(),
        Some("Continue"),
        "the fallback is UI chrome and must be localized"
    );
}

#[test]
fn a4_normal_completion_without_a_structured_next_step_offers_nothing() {
    let mut s = opened();
    prose_turn(&mut s, "权限检查已经完成。\n\n下一步：运行标签预置脚本。");

    assert_eq!(
        s.prompt_suggestion, None,
        "assistant prose is never parsed into a suggestion"
    );
    assert!(!suggestion::is_visible(&s));
}

#[test]
fn a4b_runtime_prediction_after_a_normal_answer_offers_a_ghost() {
    let mut s = opened();
    prose_turn(&mut s, "我已经定位到配置加载入口。");

    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::PromptSuggestion {
            text: "检查配置覆盖顺序".into(),
        }),
    );

    assert_eq!(s.prompt_suggestion.as_deref(), Some("检查配置覆盖顺序"));
    assert!(s.composer.is_empty());
    assert!(suggestion::is_visible(&s));
}

#[test]
fn a4ba_normal_answer_requests_one_runtime_prediction() {
    let mut s = opened();
    let id = MessageId::new("m-predict");
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::AssistantMessageStarted {
            message_id: id.clone(),
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::AssistantTextDelta {
            message_id: id.clone(),
            delta: "已经定位问题".into(),
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::AssistantMessageCompleted { message_id: id }),
    );

    let effects = reduce(&mut s, Action::Runtime(RuntimeEvent::TurnAnswered));

    assert_eq!(
        effects
            .iter()
            .filter(|effect| matches!(
                effect,
                Effect::Send(ClientCommand::RequestPromptSuggestion { .. })
            ))
            .count(),
        1
    );
}

#[test]
fn a4c_late_prediction_does_not_reappear_after_the_user_started_typing() {
    let mut s = opened();
    prose_turn(&mut s, "我已经定位到配置加载入口。");
    typed(&mut s, "我有别的问题");
    for _ in 0.."我有别的问题".chars().count() {
        reduce(&mut s, key(KeyCode::Backspace));
    }
    assert!(s.composer.is_empty());

    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::PromptSuggestion {
            text: "检查配置覆盖顺序".into(),
        }),
    );

    assert_eq!(s.prompt_suggestion, None);
}

#[test]
fn a4d_runtime_prediction_does_not_replace_a_structured_next_step() {
    let mut s = with_suggestion();

    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::PromptSuggestion {
            text: "模型猜测的下一步".into(),
        }),
    );

    assert_eq!(s.prompt_suggestion.as_deref(), Some(NEXT_STEP));
}

#[test]
fn a5_cancelled_and_failed_turns_offer_nothing() {
    let mut s = opened();
    let id = ToolCallId::new("goal");
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ToolCallStarted {
            id: id.clone(),
            name: "update_goal".into(),
            arguments: serde_json::json!({
                "status": "complete",
                "summary": "做完了。",
                "next_step": NEXT_STEP,
            })
            .to_string(),
            parallel: false,
            model_step: None,
            answer_effect: Some(AnswerEffect::Bookkeeping),
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ToolCallCompleted {
            exit_code: None,
            stop: None,
            id,
            ok: true,
            preview: "ok".into(),
            duration_ms: 5,
            applied_diff: None,
        }),
    );
    reduce(&mut s, Action::Runtime(RuntimeEvent::TurnCancelled));
    assert_eq!(
        s.prompt_suggestion, None,
        "a cancelled turn hands nothing on"
    );
    assert!(
        !s.transcript
            .items()
            .iter()
            .any(|item| matches!(item, TranscriptItem::Recap(_))),
        "a cancelled turn must not show a recap"
    );

    let mut s = opened();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::TurnFailed {
            error: "provider 502".into(),
            failure: None,
            recovery: None,
        }),
    );
    assert_eq!(s.prompt_suggestion, None);
    assert!(!suggestion::is_visible(&s));
}

#[test]
fn a6_an_existing_draft_is_never_overwritten_nor_shadowed() {
    let mut s = opened();
    reduce(&mut s, Action::Runtime(busy()));
    typed(&mut s, "我自己想问的问题");
    goal_turn(&mut s, "complete", Some(NEXT_STEP));

    assert_eq!(s.composer.text(), "我自己想问的问题");
    assert_eq!(
        s.prompt_suggestion, None,
        "no stale ghost may be parked to appear the moment the draft clears"
    );

    // Clearing the draft by hand must not resurrect it.
    for _ in 0.."我自己想问的问题".chars().count() {
        reduce(&mut s, key(KeyCode::Backspace));
    }
    assert!(s.composer.is_empty());
    assert_eq!(s.prompt_suggestion, None);
}

// ---- B. Tab -----------------------------------------------------------------

#[test]
fn b1_tab_moves_the_suggestion_into_the_buffer_and_sends_nothing() {
    let mut s = with_suggestion();
    let effects = reduce(&mut s, key(KeyCode::Tab));

    assert_eq!(s.composer.text(), NEXT_STEP);
    assert_eq!(
        s.composer.cursor(),
        NEXT_STEP.chars().count(),
        "caret lands at the end, ready to edit"
    );
    assert_eq!(s.prompt_suggestion, None);
    assert!(effects.is_empty(), "Tab sends nothing: {effects:?}");
    assert_eq!(s.workbench_focus, WorkbenchFocus::Input, "focus stays put");
    assert!(
        s.composer.history().is_empty(),
        "accepting is not submitting: no history entry"
    );
}

#[test]
fn b2_enter_after_tab_submits_exactly_once() {
    let mut s = with_suggestion();

    // Enter BEFORE Tab: the ghost is not input, so nothing is sent.
    let before = reduce(&mut s, key(KeyCode::Enter));
    assert!(
        before.is_empty(),
        "Enter on an empty buffer must not send the ghost: {before:?}"
    );
    assert!(
        s.transcript
            .items()
            .iter()
            .all(|item| !matches!(item, TranscriptItem::User(_))),
        "no user message may exist before Tab + Enter"
    );

    // Tab accepts, then Enter submits — once.
    reduce(&mut s, key(KeyCode::Tab));
    let sent = reduce(&mut s, key(KeyCode::Enter));
    let submissions: Vec<_> = sent
        .iter()
        .filter(|effect| {
            matches!(
                effect,
                Effect::Submit { command: ClientCommand::SubmitMessage { content, .. }, .. } if content == NEXT_STEP
            )
        })
        .collect();
    assert_eq!(submissions.len(), 1, "exactly one submission: {sent:?}");
    assert!(s.composer.is_empty());
    assert_eq!(
        s.composer.history(),
        &[NEXT_STEP.to_string()],
        "the accepted text enters history once, as normal input"
    );
}

#[test]
fn b3_without_a_suggestion_tab_still_switches_focus() {
    let mut s = opened();
    assert_eq!(s.prompt_suggestion, None);
    reduce(&mut s, key(KeyCode::Tab));
    assert_eq!(s.workbench_focus, WorkbenchFocus::Conversation);
}

#[test]
fn b4_file_popup_wins_tab_over_the_suggestion() {
    let mut s = with_suggestion();
    s.file_candidates = vec!["crates/leveler-tui/src/composer.rs".to_string()];
    typed(&mut s, "@composer");
    assert_eq!(
        s.prompt_suggestion, None,
        "typing already destroyed the ghost"
    );

    reduce(&mut s, key(KeyCode::Tab));
    assert!(
        s.composer
            .text()
            .contains("@crates/leveler-tui/src/composer.rs"),
        "Tab completed the file mention: {}",
        s.composer.text()
    );
    assert!(!s.composer.text().contains(NEXT_STEP));
}

#[test]
fn b5_slash_popup_wins_tab_over_the_suggestion() {
    let mut s = with_suggestion();
    typed(&mut s, "/mod");
    assert_eq!(s.prompt_suggestion, None);

    reduce(&mut s, key(KeyCode::Tab));
    assert!(
        s.composer.text().starts_with("/model"),
        "Tab completed the slash command: {}",
        s.composer.text()
    );
}

#[test]
fn b6_shift_tab_still_cycles_the_permission_profile() {
    let mut s = with_suggestion();
    let effects = reduce(&mut s, shift(KeyCode::Tab));

    assert!(
        effects.iter().any(|effect| matches!(
            effect,
            Effect::Send(ClientCommand::SetPermissionProfile { .. })
        )),
        "Shift+Tab is permission cycling, nothing else: {effects:?}"
    );
    assert!(
        s.composer.is_empty(),
        "Shift+Tab must never accept the suggestion"
    );
    assert_eq!(
        s.prompt_suggestion.as_deref(),
        Some(NEXT_STEP),
        "and it must not dismiss it either"
    );

    let effects = reduce(
        &mut s,
        Action::Key(KeyEvent::new(KeyCode::BackTab, KeyModifiers::empty())),
    );
    assert!(effects.iter().any(|effect| matches!(
        effect,
        Effect::Send(ClientCommand::SetPermissionProfile { .. })
    )));
    assert!(s.composer.is_empty());
}

// ---- C. the user edits instead ---------------------------------------------

#[test]
fn c1_typing_a_character_destroys_the_ghost_and_keeps_only_what_was_typed() {
    let mut s = with_suggestion();
    typed(&mut s, "这个订单");

    assert_eq!(s.composer.text(), "这个订单");
    assert_eq!(s.prompt_suggestion, None);
    assert!(!suggestion::is_visible(&s));
}

#[test]
fn c2_a_coalesced_text_burst_destroys_the_ghost() {
    let mut s = with_suggestion();
    reduce(&mut s, Action::TextInput("这个订单".to_string()));

    assert_eq!(s.composer.text(), "这个订单");
    assert_eq!(s.prompt_suggestion, None);
}

#[test]
fn c3_paste_destroys_the_ghost() {
    let mut s = with_suggestion();
    reduce(&mut s, Action::Paste("粘贴的内容".to_string()));

    assert_eq!(s.composer.text(), "粘贴的内容");
    assert_eq!(s.prompt_suggestion, None);
}

#[test]
fn c4_backspace_and_delete_on_an_empty_buffer_dismiss_the_ghost() {
    let mut s = with_suggestion();
    reduce(&mut s, key(KeyCode::Backspace));
    assert_eq!(s.prompt_suggestion, None);
    assert!(s.composer.is_empty());
    assert_eq!(s.composer.cursor(), 0);
    assert!(s.composer.history().is_empty());

    let mut s = with_suggestion();
    reduce(&mut s, key(KeyCode::Delete));
    assert_eq!(s.prompt_suggestion, None);
    assert!(s.composer.is_empty());
}

#[test]
fn c5_esc_dismisses_the_ghost_and_does_nothing_else() {
    let mut s = with_suggestion();
    s.notification = None;
    let effects = reduce(&mut s, key(KeyCode::Esc));

    assert_eq!(s.prompt_suggestion, None);
    assert!(effects.is_empty(), "Esc cancels nothing here: {effects:?}");
    assert_eq!(s.status, RuntimeStatus::Idle);
    assert!(s.running, "Esc must not quit");
    assert!(s.composer.is_empty());
}

#[test]
fn c6_entering_history_browse_destroys_the_ghost_for_good() {
    let mut s = with_suggestion();
    s.composer.set_history(vec!["上一条消息".to_string()]);

    reduce(&mut s, key(KeyCode::Up));
    assert_eq!(s.composer.text(), "上一条消息", "history still works");
    assert_eq!(s.prompt_suggestion, None);

    // Stepping back past the newest entry restores an empty draft — and must
    // not bring the dismissed ghost back.
    reduce(&mut s, key(KeyCode::Down));
    assert!(s.composer.is_empty());
    assert_eq!(s.prompt_suggestion, None);
    assert!(!suggestion::is_visible(&s));
}

#[test]
fn c7_the_external_editor_is_seeded_with_the_empty_buffer() {
    let mut s = with_suggestion();
    let effects = reduce(
        &mut s,
        Action::Key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::CONTROL)),
    );
    assert!(effects.is_empty());
    let effects = reduce(
        &mut s,
        Action::Key(KeyEvent::new(KeyCode::Char('e'), KeyModifiers::CONTROL)),
    );

    match effects.as_slice() {
        [Effect::OpenExternalEditor { text }] => {
            assert_eq!(text, "", "a ghost is not a draft and never seeds $EDITOR");
        }
        other => panic!("expected one OpenExternalEditor, got {other:?}"),
    }
    assert_eq!(s.prompt_suggestion, None);
}

#[test]
fn c8_staging_a_clipboard_image_dismisses_the_ghost() {
    let mut s = with_suggestion();

    // An empty bracketed-paste payload is the clipboard-image gesture: it
    // asks the runtime for the image rather than inserting text.
    let effects = reduce(&mut s, Action::Paste(String::new()));
    assert!(
        effects.iter().any(|effect| matches!(
            effect,
            Effect::Send(ClientCommand::AddClipboardImage { .. })
        )),
        "expected the clipboard-image request: {effects:?}"
    );

    // The attachment arriving is the start of a new message.
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::AttachmentAdded {
            command_id: None,
            attachment: image_attachment(),
        }),
    );
    assert_eq!(s.prompt_suggestion, None);
    assert!(!suggestion::is_visible(&s));

    let row = composer_row(&frame(&mut s, 100, 24));
    assert!(row.contains("图片 #1"), "the chip is painted: {row:?}");
    assert!(
        !row.contains(NEXT_STEP),
        "the ghost must not sit behind an attachment chip: {row:?}"
    );
}

#[test]
fn c9_a_staged_attachment_hides_the_ghost_even_if_one_is_held() {
    let mut s = with_suggestion();
    // Bypass the event path: whatever put the chip there, a staged attachment
    // means the user is composing, so the ghost must not show.
    s.pending_attachments.push(image_attachment());

    assert!(!suggestion::is_visible(&s));
    assert!(!composer_row(&frame(&mut s, 100, 24)).contains(NEXT_STEP));

    // Peeling the chip back off with Backspace leaves a clean empty composer
    // and does not resurrect the ghost.
    reduce(&mut s, key(KeyCode::Backspace));
    assert!(s.pending_attachments.is_empty());
    assert!(s.composer.is_empty());
    assert_eq!(s.prompt_suggestion, None);
}

// ---- R. `→` accepts the same ghost, or moves the caret ----------------------

#[test]
fn r1_right_arrow_on_an_empty_buffer_accepts_the_ghost_and_sends_nothing() {
    let mut s = with_suggestion();
    assert!(composer_row(&frame(&mut s, 100, 24)).contains(NEXT_STEP));

    let effects = reduce(&mut s, key(KeyCode::Right));

    assert_eq!(s.composer.text(), NEXT_STEP, "the ghost became real input");
    assert_eq!(
        s.composer.cursor(),
        NEXT_STEP.chars().count(),
        "caret lands at the end, ready to edit"
    );
    assert_eq!(s.prompt_suggestion, None);
    assert!(effects.is_empty(), "`→` sends nothing: {effects:?}");
    assert_eq!(s.workbench_focus, WorkbenchFocus::Input, "focus stays put");
    assert!(
        s.composer.history().is_empty(),
        "accepting is not submitting: no history entry"
    );
    assert!(
        s.transcript
            .items()
            .iter()
            .all(|item| !matches!(item, TranscriptItem::User(_))),
        "no user message may exist before Enter"
    );

    // The painted row now carries the same text as real input, once.
    let row = composer_row(&frame(&mut s, 100, 24));
    assert_eq!(row.matches(NEXT_STEP).count(), 1, "row: {row:?}");
}

#[test]
fn r2_enter_after_the_right_arrow_submits_exactly_once() {
    let mut s = with_suggestion();

    let before = reduce(&mut s, key(KeyCode::Enter));
    assert!(
        before.is_empty(),
        "Enter on an empty buffer must not send the ghost: {before:?}"
    );

    reduce(&mut s, key(KeyCode::Right));
    let sent = reduce(&mut s, key(KeyCode::Enter));
    let submissions = sent
        .iter()
        .filter(|effect| {
            matches!(
                effect,
                Effect::Submit { command: ClientCommand::SubmitMessage { content, .. }, .. } if content == NEXT_STEP
            )
        })
        .count();
    assert_eq!(submissions, 1, "exactly one submission: {sent:?}");
    assert_eq!(s.composer.history(), &[NEXT_STEP.to_string()]);
}

#[test]
fn r3_right_arrow_without_a_ghost_edits_nothing() {
    let mut s = opened();
    for _ in 0..3 {
        let effects = reduce(&mut s, key(KeyCode::Right));
        assert!(effects.is_empty(), "{effects:?}");
        assert!(s.composer.is_empty());
        assert_eq!(s.composer.cursor(), 0);
        assert_eq!(s.workbench_focus, WorkbenchFocus::Input);
        assert_eq!(s.prompt_suggestion, None, "no ghost may be invented");
    }
}

#[test]
fn r4_right_arrow_in_the_middle_of_a_draft_moves_the_caret() {
    let mut s = opened();
    goal_turn(&mut s, "complete", Some(NEXT_STEP));
    typed(&mut s, "这个项目怎么本地跑起来？");
    assert_eq!(s.prompt_suggestion, None, "typing destroyed the ghost");

    // Park the caret just after `这个项`, then move right one grapheme at a time.
    for _ in 0..10 {
        reduce(&mut s, key(KeyCode::Left));
    }
    let parked = s.composer.cursor();
    assert!(parked > 0 && parked < s.composer.text().chars().count());

    // A stale ghost that is not visible must never be accepted here.
    s.prompt_suggestion = Some(NEXT_STEP.to_string());
    assert!(!suggestion::is_visible(&s));
    let text = s.composer.text().to_string();
    let stepped_over: String = text.chars().take(parked + 1).collect();

    reduce(&mut s, key(KeyCode::Right));

    assert_eq!(s.composer.text(), text, "the draft is untouched");
    assert_eq!(s.composer.cursor(), parked + 1, "one grapheme to the right");
    assert_eq!(
        s.composer.cursor_row_col_display(),
        (
            0,
            unicode_width::UnicodeWidthStr::width(stepped_over.as_str())
        ),
        "the caret moved by the display width it stepped over"
    );
}

#[test]
fn r5_right_arrow_at_the_end_of_a_draft_never_appends_the_ghost() {
    // This input system renders the ghost on an EMPTY buffer only; there is no
    // prefix continuation to accept. A stale suggestion must therefore be a
    // plain no-op at the buffer end, never a half-applied completion.
    let mut s = opened();
    goal_turn(&mut s, "complete", Some(NEXT_STEP));
    typed(&mut s, "这个项");
    s.prompt_suggestion = Some(NEXT_STEP.to_string());
    assert!(!suggestion::is_visible(&s));

    reduce(&mut s, key(KeyCode::Right));

    assert_eq!(s.composer.text(), "这个项", "no duplicate prefix");
    assert_eq!(s.composer.cursor(), 3, "caret cannot pass the buffer end");
    assert_eq!(s.prompt_suggestion, Some(NEXT_STEP.to_string()));
}

#[test]
fn r6_the_accepted_text_stays_editable() {
    let mut s = with_suggestion();
    reduce(&mut s, key(KeyCode::Right));

    typed(&mut s, "，谢谢");
    assert_eq!(s.composer.text(), format!("{NEXT_STEP}，谢谢"));
    assert_eq!(s.composer.cursor(), s.composer.text().chars().count());

    reduce(&mut s, key(KeyCode::Backspace));
    assert_eq!(s.composer.text(), format!("{NEXT_STEP}，谢"));
    assert_eq!(s.composer.cursor(), s.composer.text().chars().count());

    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert!(
        effects.iter().any(|effect| matches!(
            effect,
            Effect::Submit { command: ClientCommand::SubmitMessage { content, .. }, .. }
                if *content == format!("{NEXT_STEP}，谢")
        )),
        "the edited text is what gets sent: {effects:?}"
    );
}

#[test]
fn r7_the_slash_popup_keeps_its_own_keys() {
    let mut s = with_suggestion();
    typed(&mut s, "/mod");
    assert_eq!(s.prompt_suggestion, None);
    assert!(!leveler_tui::screen::visible_slash_popup(&s).is_empty());

    reduce(&mut s, key(KeyCode::Right));
    assert_eq!(s.composer.text(), "/mod", "`→` is a caret move here");
    assert!(
        !leveler_tui::screen::visible_slash_popup(&s).is_empty(),
        "the menu is still driven by its own keys"
    );

    reduce(&mut s, key(KeyCode::Tab));
    assert!(
        s.composer.text().starts_with("/model"),
        "Tab still completes the highlighted command: {}",
        s.composer.text()
    );
}

#[test]
fn r8_the_file_popup_keeps_its_own_keys() {
    let mut s = with_suggestion();
    s.file_candidates = vec!["crates/leveler-tui/src/composer.rs".to_string()];
    typed(&mut s, "@composer");
    assert!(!leveler_tui::screen::visible_file_popup(&s).is_empty());

    let before = s.composer.text().to_string();
    reduce(&mut s, key(KeyCode::Right));
    assert_eq!(s.composer.text(), before, "`→` completed nothing");
    assert!(
        !leveler_tui::screen::visible_file_popup(&s).is_empty(),
        "the candidate menu is untouched"
    );

    reduce(&mut s, key(KeyCode::Tab));
    assert!(
        s.composer
            .text()
            .contains("@crates/leveler-tui/src/composer.rs"),
        "Tab still completes the file mention: {}",
        s.composer.text()
    );
}

#[test]
fn r9_unicode_suggestions_land_on_grapheme_boundaries() {
    let text = "看一下 👨‍👩‍👧 的进度 🚀";
    let mut s = opened();
    goal_turn(&mut s, "complete", Some(text));
    assert!(suggestion::is_visible(&s));

    reduce(&mut s, key(KeyCode::Right));

    assert_eq!(s.composer.text(), text);
    assert_eq!(
        s.composer.cursor(),
        text.graphemes(true).count(),
        "caret counts grapheme clusters, not bytes or chars"
    );
    // Accepting must place the caret exactly where typing the same text does:
    // no cluster is merged, split, or double-counted by the accept path.
    let accepted_caret = draw(&mut s, 100, 24).1;
    let mut typed_state = opened();
    typed_state.composer.replace(text);
    assert_eq!(
        accepted_caret,
        draw(&mut typed_state, 100, 24).1,
        "the accepted text and the same text typed by hand place the caret alike"
    );

    // One Backspace removes exactly one cluster — the emoji stays whole.
    reduce(&mut s, key(KeyCode::Backspace));
    assert_eq!(s.composer.text(), "看一下 👨‍👩‍👧 的进度 ");
    reduce(&mut s, key(KeyCode::Backspace));
    assert_eq!(s.composer.text(), "看一下 👨‍👩‍👧 的进度");
    reduce(&mut s, key(KeyCode::Backspace));
    assert_eq!(s.composer.text(), "看一下 👨‍👩‍👧 的进");
}

#[test]
fn r10_the_accepted_text_edits_like_any_multiline_draft() {
    let mut s = with_suggestion();
    reduce(&mut s, key(KeyCode::Right));
    reduce(
        &mut s,
        Action::Key(KeyEvent::new(KeyCode::Char('j'), KeyModifiers::CONTROL)),
    );
    typed(&mut s, "第二行");

    assert_eq!(s.composer.text(), format!("{NEXT_STEP}\n第二行"));
    let (row, col) = s.composer.cursor_row_col_display();
    assert_eq!((row, col), (1, 6), "caret ends the second line");

    reduce(&mut s, key(KeyCode::Left));
    assert_eq!(s.composer.cursor_row_col_display(), (1, 4));
    reduce(&mut s, key(KeyCode::Right));
    assert_eq!(s.composer.cursor_row_col_display(), (1, 6));

    // Walking left over the newline keeps the two lines intact, and `→` steps
    // back over it one grapheme at a time.
    let end = s.composer.text().chars().count();
    for _ in 0..8 {
        reduce(&mut s, key(KeyCode::Left));
    }
    assert_eq!(s.composer.text(), format!("{NEXT_STEP}\n第二行"));
    assert_eq!(s.composer.cursor(), end - 8);
    assert_eq!(s.composer.cursor_row_col_display().0, 0, "back on line one");
    reduce(&mut s, key(KeyCode::Right));
    assert_eq!(s.composer.cursor(), end - 7);
    assert_eq!(s.composer.text(), format!("{NEXT_STEP}\n第二行"));
}

#[test]
fn r11_an_unpainted_ghost_is_never_accepted() {
    // Shell Mode suppresses the ghost in the renderer, so it must not be
    // acceptable there either: the user cannot see what would be inserted.
    let mut s = with_suggestion();
    reduce(&mut s, key(KeyCode::Char('!')));
    assert_eq!(s.input_mode, leveler_tui::shell_mode::InputMode::Shell);
    assert!(
        !suggestion::is_visible(&s),
        "nothing is painted in Shell Mode"
    );
    assert!(!composer_row(&frame(&mut s, 100, 24)).contains(NEXT_STEP));

    let effects = reduce(&mut s, key(KeyCode::Right));
    assert!(effects.is_empty(), "{effects:?}");
    assert!(
        s.composer.is_empty(),
        "the hidden ghost never enters a command"
    );

    reduce(&mut s, key(KeyCode::Tab));
    assert!(s.composer.is_empty(), "nor does Tab insert it");
}

#[test]
fn r12_alt_right_is_still_a_word_move() {
    // Alt/Opt+→ is readline word motion; it never accepts a ghost.
    let mut s = with_suggestion();
    let effects = reduce(
        &mut s,
        Action::Key(KeyEvent::new(KeyCode::Right, KeyModifiers::ALT)),
    );
    assert!(effects.is_empty(), "{effects:?}");
    assert!(s.composer.is_empty(), "Alt+→ did not accept the ghost");
    assert!(suggestion::is_visible(&s), "the ghost is still offered");
}

// ---- D. what the terminal actually paints ----------------------------------

#[test]
fn d1_the_ghost_frame_shows_only_the_suggestion_over_an_empty_buffer() {
    for text in ["跑", NEXT_STEP] {
        let mut s = opened();
        goal_turn(&mut s, "complete", Some(text));
        let row = composer_row(&frame(&mut s, 100, 24));

        assert!(!row.contains("Tab: "), "unexpected Tab label: {row:?}");
        assert!(
            row.contains(&format!("› {text}")),
            "missing next step: {row:?}"
        );
        assert!(s.composer.is_empty(), "buffer is still empty");
    }
}

#[test]
fn d2_the_ghost_adds_no_composer_row_and_moves_no_caret() {
    let mut plain = opened();
    prose_turn(&mut plain, "做完了。");
    let (plain_screen, plain_caret) = draw(&mut plain, 100, 24);

    let mut ghosted = opened();
    goal_turn(&mut ghosted, "complete", Some(NEXT_STEP));
    let (ghost_screen, ghost_caret) = draw(&mut ghosted, 100, 24);
    assert!(composer_row(&ghost_screen).contains(NEXT_STEP));

    assert_eq!(
        plain_screen
            .lines()
            .filter(|line| line.contains('│'))
            .count(),
        ghost_screen
            .lines()
            .filter(|line| line.contains('│'))
            .count(),
        "the ghost grew the composer"
    );
    assert_eq!(
        plain_caret, ghost_caret,
        "the ghost moved the terminal caret"
    );
}

#[test]
fn d3_double_width_and_emoji_suggestions_truncate_without_panicking() {
    for text in [
        "查看 demo-order-01 的里程碑进度并把结论写进交付报告里面去",
        "ship 👨‍👩‍👧 the release 🚀🚀🚀 and then verify everything twice over",
    ] {
        for width in [12u16, 20, 40, 100] {
            let mut s = opened();
            goal_turn(&mut s, "complete", Some(text));
            let screen = frame(&mut s, width, 24);
            for line in screen.lines() {
                assert!(
                    unicode_width::UnicodeWidthStr::width(line) <= width as usize,
                    "row overflowed {width} columns: {line:?}"
                );
            }
        }
    }
}

#[test]
fn d4_a_narrow_terminal_shows_the_suggestion_without_a_label() {
    let mut s = with_suggestion();

    // 8 columns leaves the composer no content room at all — degrade, never
    // panic. This is the pre-existing tiny-terminal floor, not a ghost rule.
    let row = composer_row(&frame(&mut s, 8, 12));
    assert!(!row.contains(NEXT_STEP), "impossibly narrow row: {row:?}");

    // Available room goes directly to the suggestion text.
    for width in [10u16, 14, 18, 24] {
        let row = composer_row(&frame(&mut s, width, 12));
        assert!(
            row.contains("查"),
            "width {width} dropped the suggestion text: {row:?}"
        );
        assert!(
            !row.contains(NEXT_STEP),
            "width {width} should have truncated the body: {row:?}"
        );
    }

    // Wide enough: the suggestion fits in full.
    let row = composer_row(&frame(&mut s, 80, 24));
    assert!(!row.contains("Tab: "), "unexpected Tab label: {row:?}");
    assert!(row.contains(NEXT_STEP), "{row:?}");
}

#[test]
fn d5_real_input_replaces_the_ghost_in_the_painted_row() {
    let mut s = with_suggestion();
    typed(&mut s, "这个订单");
    let row = composer_row(&frame(&mut s, 100, 24));

    assert!(row.contains("这个订单"));
    assert!(!row.contains(NEXT_STEP), "ghost still painted: {row:?}");
}

#[test]
fn d6_the_ghost_hides_while_input_does_not_own_focus() {
    let mut s = with_suggestion();
    s.workbench_focus = WorkbenchFocus::Conversation;
    assert!(!suggestion::is_visible(&s));
    let row = composer_row(&frame(&mut s, 100, 24));
    assert!(
        !row.contains(NEXT_STEP),
        "shown without Input focus: {row:?}"
    );

    // Clicking back into the input shows it again: leaving the box only hides.
    s.workbench_focus = WorkbenchFocus::Input;
    assert!(suggestion::is_visible(&s));
    assert!(composer_row(&frame(&mut s, 100, 24)).contains(NEXT_STEP));
}

#[test]
fn d7_the_ghost_hides_while_busy_disconnected_or_off_the_conversation() {
    let mut s = with_suggestion();

    s.status = RuntimeStatus::Busy;
    assert!(!suggestion::is_visible(&s), "hidden while a turn runs");
    s.status = RuntimeStatus::Idle;

    s.runtime_connected = false;
    assert!(!suggestion::is_visible(&s), "hidden while disconnected");
    s.runtime_connected = true;

    s.active_screen = Screen::Help;
    assert!(!suggestion::is_visible(&s), "hidden off the conversation");
    s.active_screen = Screen::Conversation;

    s.turn_nav = Some(0);
    assert!(!suggestion::is_visible(&s), "hidden while reviewing turns");
    s.turn_nav = None;

    assert!(
        suggestion::is_visible(&s),
        "and back once all of that clears"
    );
}

// ---- E. lifecycle -----------------------------------------------------------

#[test]
fn e1_a_new_turn_clears_the_previous_suggestion() {
    let mut s = with_suggestion();
    reduce(&mut s, Action::Runtime(busy()));

    assert_eq!(s.prompt_suggestion, None);
    assert!(!suggestion::is_visible(&s));
}

#[test]
fn e2_session_opened_clears_the_suggestion() {
    let mut s = with_suggestion();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionOpened {
            session: snapshot(),
        }),
    );
    assert_eq!(s.prompt_suggestion, None);

    let mut s = with_suggestion();
    let mut other = snapshot();
    other.id = SessionId::new("s2");
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionOpened { session: other }),
    );
    assert_eq!(s.prompt_suggestion, None, "a session switch drops it too");
}

#[test]
fn e3_submitting_clears_the_suggestion() {
    let mut s = with_suggestion();
    typed(&mut s, "别的问题");
    reduce(&mut s, key(KeyCode::Enter));

    assert_eq!(s.prompt_suggestion, None);
    assert!(s.composer.is_empty());
}

#[test]
fn e4_a_new_turn_result_replaces_the_old_suggestion() {
    let mut s = with_suggestion();
    reduce(&mut s, Action::Runtime(busy()));
    goal_turn(&mut s, "complete", Some("发布 v0.3.0"));
    assert_eq!(s.prompt_suggestion.as_deref(), Some("发布 v0.3.0"));
}

#[test]
fn e5_notifications_and_ticks_do_not_clear_the_suggestion() {
    let mut s = with_suggestion();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::Notification {
            level: leveler_client_protocol::NotificationLevel::Info,
            message: "后台任务完成".into(),
        }),
    );
    assert_eq!(s.prompt_suggestion.as_deref(), Some(NEXT_STEP));

    s.tick += 1;
    let _ = frame(&mut s, 100, 24);
    assert_eq!(
        s.prompt_suggestion.as_deref(),
        Some(NEXT_STEP),
        "the renderer must be a pure reader"
    );
}

// ---- The acceptance flow, as two real frames -------------------------------

#[test]
fn acceptance_ghost_frame_then_accepted_frame_then_one_send() {
    let mut s = opened();
    goal_turn(&mut s, "complete", Some(NEXT_STEP));

    // Frame A — offered, not accepted.
    let frame_a = composer_row(&frame(&mut s, 80, 24));
    assert!(!frame_a.contains("Tab: "), "frame A: {frame_a:?}");
    assert!(frame_a.contains(NEXT_STEP), "frame A: {frame_a:?}");
    assert_eq!(s.composer.canonical_text(), "", "frame A buffer is empty");

    // Enter here sends nothing.
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert!(effects.is_empty(), "frame A Enter sent: {effects:?}");
    assert!(
        s.transcript
            .items()
            .iter()
            .all(|item| !matches!(item, TranscriptItem::User(_)))
    );

    // Tab.
    let effects = reduce(&mut s, key(KeyCode::Tab));
    assert!(effects.is_empty(), "Tab sent: {effects:?}");

    // Frame B — accepted into the real buffer, still not sent.
    let frame_b = composer_row(&frame(&mut s, 80, 24));
    assert!(frame_b.contains(NEXT_STEP), "frame B: {frame_b:?}");
    assert!(
        !suggestion::is_visible(&s),
        "frame B still ghosted: {frame_b:?}"
    );
    assert_eq!(s.composer.canonical_text(), NEXT_STEP);
    assert!(
        s.transcript
            .items()
            .iter()
            .all(|item| !matches!(item, TranscriptItem::User(_))),
        "Tab must not send"
    );

    // Enter now sends exactly one message.
    let effects = reduce(&mut s, key(KeyCode::Enter));
    let sends: Vec<_> = effects
        .iter()
        .filter(|effect| {
            matches!(
                effect,
                Effect::Submit { command: ClientCommand::SubmitMessage { content, .. }, .. } if content == NEXT_STEP
            )
        })
        .collect();
    assert_eq!(sends.len(), 1, "exactly one send: {effects:?}");

    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::UserMessageAdded {
            message: leveler_client_protocol::UiMessage {
                id: MessageId::new("u1"),
                role: leveler_client_protocol::UiRole::User,
                text: NEXT_STEP.to_string(),
                ordinal: None,
                kind: None,
                images: 0,
                image_refs: Vec::new(),
            },
        }),
    );
    let users: Vec<_> = s
        .transcript
        .items()
        .iter()
        .filter_map(|item| match item {
            TranscriptItem::User(text) => Some(text.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(users, vec![NEXT_STEP.to_string()], "one user message, once");
}

/// Dump the two acceptance frames as characters, for the record. Manual: run
/// with `--ignored --nocapture`.
#[test]
#[ignore = "frame evidence; run with --ignored --nocapture"]
fn evidence_two_frames() {
    let mut s = opened();
    goal_turn(&mut s, "complete", Some(NEXT_STEP));

    println!("== Frame A: offered, buffer empty ==");
    let (screen, caret) = draw(&mut s, 80, 20);
    for line in screen.lines() {
        println!("[{line}]");
    }
    println!(
        "buffer = {:?}  caret = {caret:?}",
        s.composer.canonical_text()
    );
    println!("Enter sends: {:?}", reduce(&mut s, key(KeyCode::Enter)));

    println!("== Frame B: after Tab ==");
    println!("Tab sends: {:?}", reduce(&mut s, key(KeyCode::Tab)));
    let (screen, caret) = draw(&mut s, 80, 20);
    for line in screen.lines() {
        println!("[{line}]");
    }
    println!(
        "buffer = {:?}  caret = {caret:?}",
        s.composer.canonical_text()
    );
    println!("Enter sends: {:?}", reduce(&mut s, key(KeyCode::Enter)));
}

// ---------------------------------------------------------------------------
// Recap terminal consistency (F1)
// ---------------------------------------------------------------------------

fn has_recap(state: &AppState) -> bool {
    state
        .transcript
        .items()
        .iter()
        .any(|item| matches!(item, TranscriptItem::Recap(_)))
}

/// A model declared completion and the runtime accepted the call, but the turn
/// did not end on a completed terminal. The tool result stays Ok; the terminal
/// is the authority, so no successful recap may be shown.
#[test]
fn an_accepted_completion_is_not_a_recap_when_the_turn_did_not_complete() {
    for terminal in [
        RuntimeEvent::TurnIncomplete {
            reason: "预算用尽".into(),
        },
        RuntimeEvent::TurnTruncated {
            error: "stream ended".into(),
        },
        RuntimeEvent::TurnYielded {
            reason: "本窗口结束".into(),
        },
        RuntimeEvent::TurnCancelled,
        RuntimeEvent::TurnFailed {
            error: "provider failed".into(),
            failure: None,
            recovery: None,
        },
    ] {
        let mut s = opened();
        let id = ToolCallId::new("goal-withdrawn");
        reduce(
            &mut s,
            Action::Runtime(RuntimeEvent::ToolCallStarted {
                id: id.clone(),
                name: "update_goal".into(),
                arguments: serde_json::json!({
                    "status": "complete",
                    "summary": "全部测试通过，任务完成。",
                    "next_step": "提交改动",
                })
                .to_string(),
                parallel: false,
                model_step: None,
                answer_effect: Some(AnswerEffect::Bookkeeping),
            }),
        );
        reduce(
            &mut s,
            Action::Runtime(RuntimeEvent::ToolCallCompleted {
                exit_code: None,
                stop: None,
                id,
                ok: true,
                preview: "Goal completed".into(),
                duration_ms: 5,
                applied_diff: None,
            }),
        );
        let label = format!("{terminal:?}");
        reduce(&mut s, Action::Runtime(terminal));
        assert!(
            !has_recap(&s),
            "{label}: an accepted but unsettled completion must not be a recap"
        );
        assert_ne!(
            s.prompt_suggestion.as_deref(),
            Some("提交改动"),
            "{label}: the stale next step must not become the offered input"
        );
    }
}

/// The positive side of the same rule: a completed terminal keeps its recap,
/// and a blocked terminal keeps the blocked account.
#[test]
fn a_completed_or_blocked_terminal_keeps_its_structured_recap() {
    for (status, terminal) in [
        (
            "complete",
            RuntimeEvent::TurnCompletedPartiallyUnverified {
                requirements: vec!["R1 未验证".into()],
            },
        ),
        (
            "blocked",
            RuntimeEvent::TurnBlocked {
                reason: "缺少凭据".into(),
            },
        ),
    ] {
        let mut s = opened();
        if status == "complete" {
            let answer = MessageId::new("goal-positive-answer");
            reduce(
                &mut s,
                Action::Runtime(RuntimeEvent::AssistantMessageStarted {
                    message_id: answer.clone(),
                }),
            );
            reduce(
                &mut s,
                Action::Runtime(RuntimeEvent::AssistantTextDelta {
                    message_id: answer.clone(),
                    delta: "阶段结论已交付。".into(),
                }),
            );
            reduce(
                &mut s,
                Action::Runtime(RuntimeEvent::AssistantMessageCompleted { message_id: answer }),
            );
        }
        let id = ToolCallId::new("goal-ok");
        reduce(
            &mut s,
            Action::Runtime(RuntimeEvent::ToolCallStarted {
                id: id.clone(),
                name: "update_goal".into(),
                arguments: serde_json::json!({
                    "status": status,
                    "summary": "阶段结论。",
                    "next_step": "继续处理",
                })
                .to_string(),
                parallel: false,
                model_step: None,
                answer_effect: Some(AnswerEffect::Bookkeeping),
            }),
        );
        reduce(
            &mut s,
            Action::Runtime(RuntimeEvent::ToolCallCompleted {
                exit_code: None,
                stop: None,
                id,
                ok: true,
                preview: "Goal resolved".into(),
                duration_ms: 5,
                applied_diff: None,
            }),
        );
        reduce(&mut s, Action::Runtime(terminal));
        assert!(has_recap(&s), "{status}: the terminal carries a recap");
    }
}

/// A durable recap is that turn's review. Rows that belong to the same turn
/// (a review card, a shell execution, a compaction note) can follow it, so
/// "the last item is a recap" is not the question — "this turn already has a
/// recap" is.
#[test]
fn a_turn_that_already_has_a_recap_is_not_regenerated_after_trailing_rows() {
    let mut s = reopened_with_history();
    let answer = MessageId::new("durable-answer");
    let event = RuntimeEvent::SessionHistoryLoaded {
        query_id: s.history_query.clone(),
        session_id: s.session_id.clone(),
        omitted_turns: 0,
        entries: vec![
            leveler_client_protocol::UiHistoryEntry {
                at: None,
                turn_elapsed_ms: 0,
                turn_start: true,
                event: RuntimeEvent::UserMessageAdded {
                    message: leveler_client_protocol::UiMessage {
                        id: MessageId::new("durable-user"),
                        role: leveler_client_protocol::UiRole::User,
                        text: "梳理配置".into(),
                        ordinal: None,
                        kind: None,
                        images: 0,
                        image_refs: Vec::new(),
                    },
                },
            },
            leveler_client_protocol::UiHistoryEntry {
                at: None,
                turn_elapsed_ms: 100,
                turn_start: false,
                event: RuntimeEvent::AssistantMessageStarted {
                    message_id: answer.clone(),
                },
            },
            leveler_client_protocol::UiHistoryEntry {
                at: None,
                turn_elapsed_ms: 200,
                turn_start: false,
                event: RuntimeEvent::AssistantTextDelta {
                    message_id: answer.clone(),
                    delta: "配置已梳理完毕。".into(),
                },
            },
            leveler_client_protocol::UiHistoryEntry {
                at: None,
                turn_elapsed_ms: 300,
                turn_start: false,
                event: RuntimeEvent::AssistantMessageCompleted { message_id: answer },
            },
            leveler_client_protocol::UiHistoryEntry {
                at: None,
                turn_elapsed_ms: 400,
                turn_start: false,
                event: RuntimeEvent::TurnAnswered,
            },
            leveler_client_protocol::UiHistoryEntry {
                at: None,
                turn_elapsed_ms: 500,
                turn_start: false,
                event: RuntimeEvent::AwaySummary {
                    text: "DURABLE-RECAP 配置已梳理完毕".into(),
                },
            },
            // A row of the same turn that is not a turn boundary.
            leveler_client_protocol::UiHistoryEntry {
                at: None,
                turn_elapsed_ms: 600,
                turn_start: false,
                event: RuntimeEvent::ContextCompacted { from: 100, to: 40 },
            },
        ],
    };
    let effects = reduce(&mut s, Action::Runtime(event));
    assert_eq!(
        recap_requests(&effects),
        0,
        "a turn that already has a durable recap must not ask the model again: {effects:?}"
    );
    let recaps: Vec<&str> = s
        .transcript
        .items()
        .iter()
        .filter_map(|item| match item {
            TranscriptItem::AwaySummary(text) => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(recaps, vec!["DURABLE-RECAP 配置已梳理完毕"]);
}

/// Live and reopened sessions agree: a turn that did not end successfully has
/// no generated review. Reopening must not be the event that creates one.
#[test]
fn reopening_a_non_successful_last_turn_does_not_generate_a_recap() {
    for terminal in [
        RuntimeEvent::TurnYielded {
            reason: "本窗口结束".into(),
        },
        RuntimeEvent::TurnIncomplete {
            reason: "预算用尽".into(),
        },
        RuntimeEvent::TurnCancelled,
        RuntimeEvent::TurnFailed {
            error: "provider failed".into(),
            failure: None,
            recovery: None,
        },
    ] {
        let mut s = reopened_with_history();
        let label = format!("{terminal:?}");
        let event = RuntimeEvent::SessionHistoryLoaded {
            query_id: s.history_query.clone(),
            session_id: s.session_id.clone(),
            omitted_turns: 0,
            entries: vec![
                leveler_client_protocol::UiHistoryEntry {
                    at: None,
                    turn_elapsed_ms: 0,
                    turn_start: true,
                    event: RuntimeEvent::UserMessageAdded {
                        message: leveler_client_protocol::UiMessage {
                            id: MessageId::new("terminal-user"),
                            role: leveler_client_protocol::UiRole::User,
                            text: "做一件事".into(),
                            ordinal: None,
                            kind: None,
                            images: 0,
                            image_refs: Vec::new(),
                        },
                    },
                },
                leveler_client_protocol::UiHistoryEntry {
                    at: None,
                    turn_elapsed_ms: 100,
                    turn_start: false,
                    event: terminal,
                },
            ],
        };
        let effects = reduce(&mut s, Action::Runtime(event));
        assert_eq!(
            recap_requests(&effects),
            0,
            "{label}: reopening must not invent a review for a non-successful terminal"
        );
    }
}

/// The blocked terminal already states the model's reason. Repeating the same
/// summary in the recap duplicates it; only the next action is new.
#[test]
fn a_blocked_summary_is_not_repeated_as_a_recap() {
    let mut s = opened();
    goal_turn(&mut s, "blocked", Some("补上缺失的凭据再继续"));

    let text = frame(&mut s, 120, 40);
    assert_eq!(
        text.matches("阶段一已经完成。").count(),
        1,
        "the blocked summary belongs to the terminal, not twice: {text}"
    );
    assert!(
        text.contains("补上缺失的凭据再继续"),
        "the next action must stay visible: {text}"
    );
}

/// Without a next action there is nothing new to add: the terminal's reason is
/// the whole blocked account.
#[test]
fn a_blocked_goal_without_a_next_step_has_no_recap_row() {
    let mut s = opened();
    goal_turn_with_args(
        &mut s,
        serde_json::json!({ "status": "blocked", "summary": "缺少凭据" }),
        true,
    );

    assert!(!has_recap(&s), "no separate recap is owed");
    let text = frame(&mut s, 120, 40);
    assert!(
        text.contains("缺少凭据"),
        "the reason stays visible: {text}"
    );
}

/// A goal terminal that had a structured recap live rebuilds the same recap
/// from the durable event log; reopening does not add a generated one.
#[test]
fn replaying_a_goal_terminal_rebuilds_the_same_recap_once() {
    for (status, terminal) in [
        ("complete", RuntimeEvent::TurnCompleted),
        (
            "blocked",
            RuntimeEvent::TurnBlocked {
                reason: "缺少凭据".into(),
            },
        ),
    ] {
        let mut s = reopened_with_history();
        let answer = MessageId::new("replay-answer");
        let tool = ToolCallId::new("replay-goal");
        let entries = vec![
            leveler_client_protocol::UiHistoryEntry {
                at: None,
                turn_elapsed_ms: 0,
                turn_start: true,
                event: RuntimeEvent::UserMessageAdded {
                    message: leveler_client_protocol::UiMessage {
                        id: MessageId::new("replay-user"),
                        role: leveler_client_protocol::UiRole::User,
                        text: "做一件事".into(),
                        ordinal: None,
                        kind: None,
                        images: 0,
                        image_refs: Vec::new(),
                    },
                },
            },
            leveler_client_protocol::UiHistoryEntry {
                at: None,
                turn_elapsed_ms: 100,
                turn_start: false,
                event: RuntimeEvent::AssistantMessageStarted {
                    message_id: answer.clone(),
                },
            },
            leveler_client_protocol::UiHistoryEntry {
                at: None,
                turn_elapsed_ms: 200,
                turn_start: false,
                event: RuntimeEvent::AssistantTextDelta {
                    message_id: answer.clone(),
                    delta: "结论。".into(),
                },
            },
            leveler_client_protocol::UiHistoryEntry {
                at: None,
                turn_elapsed_ms: 300,
                turn_start: false,
                event: RuntimeEvent::AssistantMessageCompleted { message_id: answer },
            },
            leveler_client_protocol::UiHistoryEntry {
                at: None,
                turn_elapsed_ms: 400,
                turn_start: false,
                event: RuntimeEvent::ToolCallStarted {
                    id: tool.clone(),
                    name: "update_goal".into(),
                    arguments: serde_json::json!({
                        "status": status,
                        "summary": "阶段结论。",
                        "next_step": "继续处理",
                    })
                    .to_string(),
                    parallel: false,
                    model_step: None,
                    answer_effect: Some(AnswerEffect::Bookkeeping),
                },
            },
            leveler_client_protocol::UiHistoryEntry {
                at: None,
                turn_elapsed_ms: 500,
                turn_start: false,
                event: RuntimeEvent::ToolCallCompleted {
                    exit_code: None,
                    stop: None,
                    id: tool,
                    ok: true,
                    preview: "Goal resolved".into(),
                    duration_ms: 5,
                    applied_diff: None,
                },
            },
            leveler_client_protocol::UiHistoryEntry {
                at: None,
                turn_elapsed_ms: 600,
                turn_start: false,
                event: terminal,
            },
        ];
        let event = RuntimeEvent::SessionHistoryLoaded {
            query_id: s.history_query.clone(),
            session_id: s.session_id.clone(),
            omitted_turns: 0,
            entries,
        };
        let effects = reduce(&mut s, Action::Runtime(event));
        assert_eq!(recap_requests(&effects), 0, "{status}");
        let recaps: Vec<&leveler_tui::transcript::RecapBlock> = s
            .transcript
            .items()
            .iter()
            .filter_map(|item| match item {
                TranscriptItem::Recap(block) => Some(block),
                _ => None,
            })
            .collect();
        assert_eq!(recaps.len(), 1, "{status}: one recap");
        if status == "blocked" {
            assert_eq!(recaps[0].summary, None, "the terminal carries the reason");
            assert_eq!(recaps[0].next_step.as_deref(), Some("继续处理"));
        } else {
            assert_eq!(recaps[0].summary.as_deref(), Some("阶段结论。"));
        }
    }
}
