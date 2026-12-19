//! The turn boundary owns the live activity roster.
//!
//! Dogfood: after Turn N ended with `Euclid ✓`, the next question opened Turn
//! N+1 and Euclid was still painted in the activity strip — a terminal child
//! of a finished turn presented as work in flight. The transcript keeps it
//! (history); the live roster must not.
//!
//! Every case here drives the same [`reduce`] the live stream, the replay and
//! the reconnect all use, so one fix covers all three paths.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};

use leveler_client_protocol::{
    FailureCategory, FailureDelivery, FailureRetryability, FailureSource, PlanStepStatus,
    RuntimeEvent, RuntimeStatus, SessionId, UiChildAgent, UiChildState, UiFailure, UiHistoryEntry,
    UiPlan, UiPlanStep, UiSessionSnapshot,
};
use leveler_tui::action::Action;
use leveler_tui::multi_agent::ChildStatus;
use leveler_tui::reducer::reduce;
use leveler_tui::screen::Screen;
use leveler_tui::state::{AppState, Boot};
use leveler_tui::theme::Theme;
use leveler_tui::transcript::TranscriptItem;

fn key(code: KeyCode) -> Action {
    Action::Key(KeyEvent::new(code, KeyModifiers::empty()))
}

fn state() -> AppState {
    AppState::new(
        Theme::no_color(),
        Boot {
            session_id: SessionId::new("s1"),
            user: "麻凡".to_string(),
            version: "0.1.0".to_string(),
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

fn snapshot() -> UiSessionSnapshot {
    UiSessionSnapshot {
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
        mode: leveler_client_protocol::PermissionProfile::Assisted,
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
    let mut s = state();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionOpened {
            session: snapshot(),
        }),
    );
    s
}

fn typed(s: &mut AppState, text: &str) {
    for ch in text.chars() {
        reduce(s, key(KeyCode::Char(ch)));
    }
}

/// Type a message and send it the way the user does.
fn ask(s: &mut AppState, text: &str) {
    typed(s, text);
    reduce(s, key(KeyCode::Enter));
}

/// One `SubAgentUpdated`, as the runtime carries it.
fn child_update(
    id: &str,
    nickname: &str,
    done: bool,
    ok: bool,
    detail: &str,
    stop: Option<leveler_client_protocol::ChildStop>,
) -> RuntimeEvent {
    RuntimeEvent::SubAgentUpdated {
        id: id.into(),
        nickname: nickname.into(),
        role: "explorer".into(),
        title: None,
        done,
        ok,
        detail: detail.into(),
        profile_id: None,
        profile_role: None,
        read_only: true,
        agent: None,
        contribution: None,
        outcome: None,
        stop,
        limit: None,
        background: Some(true),
        scope: Vec::new(),
    }
}

fn history_has_child(s: &AppState, id: &str) -> bool {
    s.transcript
        .items()
        .iter()
        .any(|i| matches!(i, TranscriptItem::SubAgent(b) if b.id == id))
}

fn live_has_child(s: &AppState, id: &str) -> bool {
    s.team.children.iter().any(|c| c.id == id)
}

/// Render the whole screen to text (TestBackend).
fn rendered(state: &mut AppState, w: u16, h: u16) -> String {
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
    term.draw(|f| leveler_tui::render::render(f, state))
        .unwrap();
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
    out
}

/// A current-activity strip row: `{glyph} {name} · {time} ↗`. Only the
/// activity strip carries the `↗`; the transcript's sub-agent head does not.
fn strip_has_activity_row(frame: &str, name: &str) -> bool {
    frame.lines().any(|l| l.contains(name) && l.contains('↗'))
}

fn click_at(s: &mut AppState, column: u16, row: u16) {
    reduce(
        s,
        Action::Mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column,
            row,
            modifiers: KeyModifiers::empty(),
        }),
    );
}

/// Click the input-area Plan entry the last frame actually painted.
fn click_plan_bar(s: &mut AppState) {
    let (row, x0, x1) = s
        .plan_hit
        .expect("the input-area Plan entry is actually visible");
    click_at(s, x0 + (x1.saturating_sub(x0)).max(1) / 2, row);
}

/// Click the painted conversation row containing `needle`.
fn click_conversation_row(s: &mut AppState, needle: &str, w: u16, h: u16) {
    let frame = rendered(s, w, h);
    let row = frame
        .lines()
        .position(|line| line.contains(needle))
        .unwrap_or_else(|| panic!("`{needle}` not painted:\n{frame}")) as u16;
    let (cx, _, _, _) = s.conv.rect.expect("conversation rect");
    click_at(s, cx + 1, row);
}

fn failed_503() -> UiFailure {
    UiFailure {
        category: FailureCategory::Provider,
        source: FailureSource::Provider,
        provider: Some("mock".into()),
        model: Some("mock-a".into()),
        provider_code: Some("service_overloaded".into()),
        request_id: None,
        transport_fault: None,
        status: Some(503),
        retries: Some(2),
        retryability: FailureRetryability::Safe,
        delivery: FailureDelivery::NotSent,
        summary: "service unavailable".into(),
        detail: "overloaded".into(),
    }
}

fn last_archived_plan(s: &AppState) -> &UiPlan {
    s.transcript
        .items()
        .iter()
        .rev()
        .find_map(|item| match item {
            TranscriptItem::Plan(plan) => Some(plan),
            _ => None,
        })
        .expect("an archived plan")
}

fn plan(steps: &[(&str, PlanStepStatus)]) -> UiPlan {
    UiPlan {
        steps: steps
            .iter()
            .enumerate()
            .map(|(index, (description, status))| UiPlanStep {
                index,
                description: (*description).to_string(),
                status: *status,
            })
            .collect(),
        state: Default::default(),
    }
}

#[test]
fn a_terminal_turn_moves_the_exact_partial_plan_into_history() {
    let mut s = opened();
    ask(&mut s, "问题 A");
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::PlanUpdated {
            plan: plan(&[
                ("步骤一", PlanStepStatus::Done),
                ("步骤二", PlanStepStatus::Done),
                ("步骤三", PlanStepStatus::Pending),
            ]),
            created: false,
            call_id: None,
        }),
    );
    reduce(&mut s, Action::Runtime(RuntimeEvent::TurnCompleted));

    assert!(s.plan.is_none(), "terminal work cannot remain active");
    let archived = last_archived_plan(&s);
    assert_eq!(archived.steps.len(), 3, "exact declaration preserved");
    assert_eq!(archived.steps[0].status, PlanStepStatus::Done);
    assert_eq!(archived.steps[1].status, PlanStepStatus::Done);
    assert_eq!(archived.steps[2].status, PlanStepStatus::Pending);
    assert_eq!(archived.steps[2].description, "步骤三");

    let terminal = rendered(&mut s, 120, 40);
    assert!(
        terminal.contains("○ 计划 2/3 · 最后记录 ↗"),
        "terminal plan stays a compact last record:\n{terminal}"
    );
    assert_eq!(
        terminal.matches("○ 计划 2/3 · 最后记录 ↗").count(),
        1,
        "the live entry and history never duplicate one plan:\n{terminal}"
    );
    assert!(
        !terminal.contains("步骤三"),
        "terminal history stays compact; steps live behind the detail entry:\n{terminal}"
    );
    assert!(
        s.plan_hit.is_some(),
        "the tall frame paints the Plan entry:\n{terminal}"
    );
    click_plan_bar(&mut s);
    assert_eq!(s.active_screen, Screen::Plan);
    assert!(s.plan_detail_item.is_none());
    let detail = rendered(&mut s, 120, 40);
    for step in ["步骤一", "步骤二", "步骤三"] {
        assert!(
            detail.contains(step),
            "the Plan detail shows the archived {step}:\n{detail}"
        );
    }
    reduce(&mut s, key(KeyCode::Esc));
    assert_eq!(s.active_screen, Screen::Conversation);

    ask(&mut s, "问题 B");
    assert!(
        s.plan.is_none(),
        "the old plan must not become Turn 2 activity"
    );
    let next = rendered(&mut s, 120, 40);
    assert!(
        next.contains("○ 计划 2/3 · 最后记录 ↗"),
        "Turn 1 history remains visible as its compact record:\n{next}"
    );
    assert_eq!(
        next.matches("○ 计划 2/3 · 最后记录 ↗").count(),
        1,
        "one historical entry, no duplicate:\n{next}"
    );
    assert!(
        !next.contains("步骤三"),
        "Turn 2 must not expand the old plan:\n{next}"
    );
    assert!(
        s.plan_hit.is_none(),
        "while Turn 2 has no plan the input entry is absent"
    );
    click_conversation_row(&mut s, "计划 2/3", 120, 40);
    assert_eq!(s.active_screen, Screen::Plan);
    let old_detail = rendered(&mut s, 120, 40);
    for step in ["步骤一", "步骤二", "步骤三"] {
        assert!(
            old_detail.contains(step),
            "old plan detail shows {step}:\n{old_detail}"
        );
    }
}

#[test]
fn a_fully_done_plan_is_kept_until_terminal_then_disappears() {
    let mut s = opened();
    ask(&mut s, "问题 A");
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::PlanUpdated {
            plan: plan(&[
                ("步骤一", PlanStepStatus::Done),
                ("步骤二", PlanStepStatus::Done),
                ("步骤三", PlanStepStatus::Done),
            ]),
            created: false,
            call_id: None,
        }),
    );
    assert!(
        s.plan.is_some(),
        "the reducer retains lifecycle truth until terminal"
    );
    reduce(&mut s, Action::Runtime(RuntimeEvent::TurnCompleted));
    assert!(s.plan.is_none());
    assert!(
        !s.transcript
            .items()
            .iter()
            .any(|item| matches!(item, TranscriptItem::Plan(_))),
        "a completed checklist is not conversation history"
    );
    let frame = rendered(&mut s, 120, 40);
    assert!(
        !frame.contains("3/3") && !frame.contains("步骤一"),
        "the completed checklist leaves the screen:\n{frame}"
    );
}

#[test]
fn replay_archives_a_terminal_plan_without_making_it_live() {
    let mut s = opened();
    let query_id = leveler_client_protocol::CommandId::generate();
    s.history_query = Some(query_id.clone());
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionHistoryLoaded {
            query_id: Some(query_id),
            session_id: SessionId::new("s1"),
            omitted_turns: 0,
            entries: vec![
                UiHistoryEntry {
                    at: None,
                    turn_elapsed_ms: 0,
                    turn_start: true,
                    event: RuntimeEvent::PlanUpdated {
                        plan: plan(&[("历史步骤", PlanStepStatus::Running)]),
                        created: false,
                        call_id: None,
                    },
                },
                UiHistoryEntry {
                    at: None,
                    turn_elapsed_ms: 10,
                    turn_start: false,
                    event: RuntimeEvent::TurnIncomplete {
                        reason: "blocked".into(),
                    },
                },
            ],
        }),
    );

    assert!(
        s.plan.is_none(),
        "history replay cannot populate active plan"
    );
    let archived = last_archived_plan(&s);
    assert_eq!(archived.steps.len(), 1);
    assert_eq!(archived.steps[0].description, "历史步骤");
    assert_eq!(archived.steps[0].status, PlanStepStatus::Running);

    let frame = rendered(&mut s, 120, 40);
    assert!(
        frame.contains("○ 计划 0/1 · 最后记录 ↗"),
        "replay keeps a compact historical record:\n{frame}"
    );
    assert!(
        !frame.contains("历史步骤"),
        "replay does not auto-expand steps:\n{frame}"
    );
    assert!(s.plan_hit.is_some(), "the tall frame paints the Plan entry");
    click_plan_bar(&mut s);
    assert_eq!(s.active_screen, Screen::Plan);
    let detail = rendered(&mut s, 120, 40);
    assert!(
        detail.contains("历史步骤"),
        "the replayed plan detail is reachable:\n{detail}"
    );
    reduce(&mut s, key(KeyCode::Esc));
    assert_eq!(s.active_screen, Screen::Conversation);

    // Narrow: the input entry no longer fits, so the conversation's compact
    // record becomes the one accessible entry — wrapped, never lost.
    let narrow = rendered(&mut s, 12, 40);
    assert!(
        s.plan_hit.is_none(),
        "narrow terminal hides the Plan bar:\n{narrow}"
    );
    assert!(
        narrow.lines().any(|line| line.contains("计划")),
        "the compact record wraps instead of disappearing:\n{narrow}"
    );
    click_conversation_row(&mut s, "计划", 12, 40);
    assert_eq!(s.active_screen, Screen::Plan);
    let detail = rendered(&mut s, 120, 40);
    assert!(
        detail.contains("历史步骤"),
        "the wrapped historical entry opens the same plan:\n{detail}"
    );
}

#[test]
fn failed_turn_archives_its_exact_plan_without_leaving_active_work() {
    let mut s = opened();
    ask(&mut s, "问题 A");
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::PlanUpdated {
            plan: plan(&[
                ("已完成", PlanStepStatus::Done),
                ("失败步骤", PlanStepStatus::Failed),
                ("未开始", PlanStepStatus::Pending),
            ]),
            created: false,
            call_id: None,
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::TurnFailed {
            error: "boom".into(),
            failure: None,
            recovery: None,
        }),
    );

    assert!(s.plan.is_none(), "a failed turn is terminal");
    let archived = s
        .transcript
        .items()
        .iter()
        .rev()
        .find_map(|item| match item {
            TranscriptItem::Plan(plan) => Some(plan),
            _ => None,
        })
        .expect("the failed turn's exact plan is archived");
    assert_eq!(archived.steps.len(), 3, "exact declaration preserved");
    assert_eq!(archived.steps[1].description, "失败步骤");
    assert_eq!(archived.steps[2].description, "未开始");
    let frame = rendered(&mut s, 120, 40);
    assert!(
        frame.contains("▸ ✗ 请求失败"),
        "the terminal failure is visible:\n{frame}"
    );
    // A blocking failure owns the status area: the input-area Plan bar yields,
    // and the conversation's compact record keeps the exact plan reachable.
    assert!(
        s.plan_hit.is_none(),
        "the Plan bar yields to the blocking failure"
    );
    assert_eq!(
        frame.matches("✕ 计划 1/3 · 执行失败 ↗").count(),
        1,
        "the failed plan keeps one compact historical entry:\n{frame}"
    );
    assert!(
        !frame.contains("失败步骤") && !frame.contains("未开始"),
        "the failed plan stays compact until opened:\n{frame}"
    );
}

#[test]
fn historical_and_current_plans_render_on_separate_surfaces() {
    let mut s = opened();
    ask(&mut s, "问题 A");
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::PlanUpdated {
            plan: plan(&[("旧计划步骤", PlanStepStatus::Pending)]),
            created: false,
            call_id: None,
        }),
    );
    reduce(&mut s, Action::Runtime(RuntimeEvent::TurnCancelled));
    ask(&mut s, "问题 B");
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::PlanUpdated {
            plan: plan(&[("当前计划步骤", PlanStepStatus::Running)]),
            created: false,
            call_id: None,
        }),
    );

    assert_eq!(
        s.plan.as_ref().unwrap().steps[0].description,
        "当前计划步骤"
    );
    let frame = rendered(&mut s, 120, 40);
    assert!(
        frame.contains("○ 计划 0/1 · 最后记录 ↗"),
        "old plan stays a compact historical entry:\n{frame}"
    );
    assert!(
        frame.contains("● 计划 0/1 · 当前计划步骤 ↗"),
        "current plan is the live input entry:\n{frame}"
    );
    assert!(
        !frame.contains("旧计划步骤"),
        "history stays compact:\n{frame}"
    );

    // The historical entry opens the historical plan, never the live one.
    click_conversation_row(&mut s, "○ 计划 0/1 · 最后记录", 120, 40);
    assert_eq!(s.active_screen, Screen::Plan);
    let history_detail = rendered(&mut s, 120, 40);
    assert!(history_detail.contains("旧计划步骤"), "{history_detail}");
    assert!(!history_detail.contains("当前计划步骤"), "{history_detail}");
    reduce(&mut s, key(KeyCode::Esc));
    assert_eq!(s.active_screen, Screen::Conversation);

    // The input-area entry opens the current plan, never the historical one.
    rendered(&mut s, 120, 40);
    assert!(s.plan_hit.is_some());
    click_plan_bar(&mut s);
    assert_eq!(s.active_screen, Screen::Plan);
    let current_detail = rendered(&mut s, 120, 40);
    assert!(current_detail.contains("当前计划步骤"), "{current_detail}");
    assert!(!current_detail.contains("旧计划步骤"), "{current_detail}");
}

#[test]
fn retry_exhaustion_with_an_open_plan_keeps_one_accessible_history_entry() {
    let mut s = opened();
    ask(&mut s, "问题 A");
    s.pending_submissions.clear();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::PlanUpdated {
            plan: plan(&[
                ("步骤一", PlanStepStatus::Done),
                ("步骤二", PlanStepStatus::Pending),
            ]),
            created: false,
            call_id: None,
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ModelRetrying {
            attempt: 1,
            max_attempts: 2,
            delay_ms: 3_000,
            failure: Some(failed_503()),
        }),
    );
    let retrying = rendered(&mut s, 120, 40);
    assert!(
        retrying.contains("模型服务暂时不可用 (HTTP 503) · 重试 1/2"),
        "retry row owns the status area:\n{retrying}"
    );
    assert!(
        !retrying.contains("计划 1/2"),
        "retrying hides the live plan:\n{retrying}"
    );
    assert!(s.plan.is_some(), "a retry does not destroy the live plan");
    assert!(
        s.plan_hit.is_none(),
        "the Plan bar is hidden while retrying"
    );

    // Recovery restores the same plan once, from the same state.
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::AssistantAttemptReset { message_id: None }),
    );
    let recovered = rendered(&mut s, 120, 40);
    assert_eq!(
        recovered.matches("● 计划 1/2").count(),
        1,
        "recovery restores one Plan entry:\n{recovered}"
    );
    assert!(s.plan_hit.is_some(), "{recovered}");

    // Exhausted retries end in TurnFailed; the archived plan remains reachable.
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ModelRetrying {
            attempt: 2,
            max_attempts: 2,
            delay_ms: 3_000,
            failure: Some(failed_503()),
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::TurnFailed {
            error: "HTTP 503".into(),
            failure: Some(failed_503()),
            recovery: None,
        }),
    );
    assert!(s.plan.is_none());
    assert_eq!(s.status, RuntimeStatus::Error);
    let archived = last_archived_plan(&s);
    assert_eq!(archived.steps.len(), 2);
    assert_eq!(archived.steps[0].status, PlanStepStatus::Done);
    assert_eq!(archived.steps[1].status, PlanStepStatus::Pending);

    let failed = rendered(&mut s, 120, 40);
    assert!(failed.contains("▸ ✗ 请求失败"), "{failed}");
    assert!(
        failed.contains("✕ 模型服务暂时不可用 (HTTP 503) · 已重试 2 次"),
        "terminal failure keeps the real code and retry count in error red:\n{failed}"
    );
    assert_eq!(
        failed.matches("○ 计划 1/2 · 最后记录 ↗").count(),
        1,
        "the historical entry replaces the hidden Plan bar:\n{failed}"
    );
    assert!(
        !failed.contains("步骤一") && !failed.contains("步骤二"),
        "no auto-expanded steps on failure:\n{failed}"
    );
    assert!(
        s.plan_hit.is_none(),
        "the blocking failure hides the input-area Plan bar"
    );

    // A late retry after the terminal cannot resurrect the retry state or
    // change the single entry.
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ModelRetrying {
            attempt: 2,
            max_attempts: 2,
            delay_ms: 3_000,
            failure: Some(failed_503()),
        }),
    );
    let after_late = rendered(&mut s, 120, 40);
    assert!(
        !after_late.contains("后重试"),
        "late retry ignored:\n{after_late}"
    );
    assert_eq!(
        after_late.matches("○ 计划 1/2 · 最后记录 ↗").count(),
        1,
        "{after_late}"
    );

    click_conversation_row(&mut s, "○ 计划 1/2 · 最后记录", 120, 40);
    assert_eq!(s.active_screen, Screen::Plan);
    let detail = rendered(&mut s, 120, 40);
    assert!(detail.contains("步骤一"), "{detail}");
    assert!(detail.contains("步骤二"), "{detail}");
}

#[test]
fn plan_dedupe_follows_the_actually_visible_entry_across_resize() {
    let mut s = opened();
    ask(&mut s, "问题 A");
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::PlanUpdated {
            plan: plan(&[
                ("步骤一", PlanStepStatus::Done),
                ("步骤二", PlanStepStatus::Pending),
            ]),
            created: false,
            call_id: None,
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::TurnIncomplete {
            reason: "ended".into(),
        }),
    );

    let tall = rendered(&mut s, 120, 40);
    assert!(s.plan_hit.is_some(), "{tall}");
    assert_eq!(tall.matches("○ 计划 1/2 · 最后记录 ↗").count(), 1, "{tall}");
    assert!(!tall.contains("步骤一"), "{tall}");

    // Short terminal: the bar does not fit; the scrollable conversation
    // carries the compact entry that opens the same authoritative plan.
    let short = rendered(&mut s, 120, 13);
    assert!(
        s.plan_hit.is_none(),
        "short terminal hides the Plan bar:\n{short}"
    );
    s.conv.auto_scroll = false;
    let mut found = None;
    for scroll in 0..12 {
        s.conv.scroll = scroll;
        let frame = rendered(&mut s, 120, 13);
        if frame.contains("○ 计划 1/2 · 最后记录 ↗") {
            found = Some(frame);
            break;
        }
    }
    let short_frame =
        found.unwrap_or_else(|| panic!("the compact plan record is never painted at height 13"));
    assert_eq!(
        short_frame.matches("○ 计划 1/2 · 最后记录 ↗").count(),
        1,
        "{short_frame}"
    );
    click_conversation_row(&mut s, "○ 计划 1/2 · 最后记录", 120, 13);
    assert_eq!(s.active_screen, Screen::Plan);
    let detail = rendered(&mut s, 120, 40);
    assert!(
        detail.contains("步骤一") && detail.contains("步骤二"),
        "{detail}"
    );
    reduce(&mut s, key(KeyCode::Esc));
    s.conv.auto_scroll = true;

    // Back to tall: the bar returns and no duplicate survives the cache.
    let tall_again = rendered(&mut s, 120, 40);
    assert!(s.plan_hit.is_some(), "{tall_again}");
    assert_eq!(
        tall_again.matches("○ 计划 1/2 · 最后记录 ↗").count(),
        1,
        "{tall_again}"
    );

    // Narrow terminal: the bar cannot fit its core; the wrapped conversation
    // record is the one accessible entry.
    let narrow = rendered(&mut s, 12, 40);
    assert!(
        s.plan_hit.is_none(),
        "narrow terminal hides the Plan bar:\n{narrow}"
    );
    assert!(narrow.lines().any(|line| line.contains("计划")), "{narrow}");
    click_conversation_row(&mut s, "计划", 12, 40);
    assert_eq!(s.active_screen, Screen::Plan);
    let detail = rendered(&mut s, 120, 40);
    assert!(
        detail.contains("步骤一") && detail.contains("步骤二"),
        "{detail}"
    );
}

#[test]
fn a_paused_waiting_plan_is_shown_once_and_remains_accessible() {
    let mut s = opened();
    ask(&mut s, "阶段 1 完成后停下");
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::PlanUpdated {
            plan: plan(&[
                ("阶段一步骤", PlanStepStatus::Done),
                ("阶段二步骤", PlanStepStatus::Pending),
            ]),
            created: false,
            call_id: None,
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::TurnPaused {
            reason: "等待确认".into(),
        }),
    );
    // Before the durable pause projection arrives the plan is neutral; the
    // projection change alone must invalidate the cached conversation.
    let neutral = rendered(&mut s, 120, 40);
    assert!(neutral.contains("最后记录"), "{neutral}");
    assert!(!neutral.contains("等待用户确认"), "{neutral}");

    s.execution_goal = Some(leveler_client_protocol::UiExecutionTask {
        goal_id: "g1".into(),
        objective: "暂停目标".into(),
        running: false,
        user_paused: true,
    });

    let tall = rendered(&mut s, 120, 40);
    assert!(s.plan_hit.is_some(), "{tall}");
    assert_eq!(
        tall.matches("等待用户确认").count(),
        1,
        "the waiting label is not duplicated in the conversation:\n{tall}"
    );
    assert_eq!(
        tall.matches("○ 计划 1/2 · 等待用户确认 ↗").count(),
        1,
        "{tall}"
    );
    assert!(!tall.contains("阶段二步骤"), "{tall}");

    // Short terminal: the waiting record moves to the conversation, once.
    let short = rendered(&mut s, 120, 13);
    assert!(s.plan_hit.is_none(), "{short}");
    s.conv.auto_scroll = false;
    let mut found = None;
    for scroll in 0..12 {
        s.conv.scroll = scroll;
        let frame = rendered(&mut s, 120, 13);
        if frame.contains("计划 1/2") && frame.contains("等待用户确认") {
            found = Some(frame);
            break;
        }
    }
    let short_frame =
        found.unwrap_or_else(|| panic!("the waiting plan record is never painted at height 13"));
    assert_eq!(
        short_frame.matches("等待用户确认").count(),
        1,
        "{short_frame}"
    );
    click_conversation_row(&mut s, "等待用户确认", 120, 13);
    assert_eq!(s.active_screen, Screen::Plan);
    let detail = rendered(&mut s, 120, 40);
    assert!(detail.contains("阶段一步骤"), "{detail}");
    assert!(detail.contains("阶段二步骤"), "{detail}");
}

/// The core regression: a child that reached its terminal in Turn 1 is not
/// Turn 2's activity, while Turn 1's transcript still shows it.
#[test]
fn a_settled_child_leaves_the_live_roster_when_the_next_turn_begins() {
    let mut s = opened();
    ask(&mut s, "问题 A");
    reduce(
        &mut s,
        Action::Runtime(child_update(
            "c1",
            "Euclid",
            false,
            false,
            "你在 CodeLeveler 仓库中加固 extract 模块。",
            None,
        )),
    );
    reduce(
        &mut s,
        Action::Runtime(child_update("c1", "Euclid", true, true, "完成", None)),
    );
    assert!(
        live_has_child(&s, "c1"),
        "a child is live during its own turn"
    );
    assert!(history_has_child(&s, "c1"));
    reduce(&mut s, Action::Runtime(RuntimeEvent::TurnCompleted));
    assert_eq!(s.status, RuntimeStatus::Idle);

    ask(&mut s, "问题 B");
    assert_eq!(s.status, RuntimeStatus::Busy, "a new turn began");
    assert!(
        !live_has_child(&s, "c1"),
        "Turn 1's terminal child must not be Turn 2's current activity"
    );
    assert!(
        s.team.children.is_empty(),
        "no child belongs to Turn 2: {:?}",
        s.team.children
    );
    assert!(
        history_has_child(&s, "c1"),
        "Turn 1's transcript must keep the child"
    );
}

/// Completed, failed and cancelled are all terminal: none of them leaks into
/// the next turn.
#[test]
fn every_terminal_outcome_of_a_finished_turn_leaves_the_live_roster() {
    use leveler_client_protocol::ChildStop;
    let mut s = opened();
    ask(&mut s, "问题 A");
    for (id, nickname, ok, stop) in [
        ("c1", "Euclid", true, ChildStop::Completed),
        ("c2", "Newton", false, ChildStop::Cancelled),
        ("c3", "Curie", false, ChildStop::Failed),
    ] {
        reduce(
            &mut s,
            Action::Runtime(child_update(id, nickname, false, false, "task", None)),
        );
        reduce(
            &mut s,
            Action::Runtime(child_update(id, nickname, true, ok, "settled", Some(stop))),
        );
    }
    assert_eq!(s.team.children.len(), 3, "all three are live in their turn");
    reduce(&mut s, Action::Runtime(RuntimeEvent::TurnCompleted));

    ask(&mut s, "问题 B");
    assert!(
        s.team.children.is_empty(),
        "terminal children must leave: {:?}",
        s.team.children
    );
    for id in ["c1", "c2", "c3"] {
        assert!(history_has_child(&s, id), "{id} must stay in history");
    }
}

/// A child still open when the turn ended may be continued or settled by a
/// later turn, so it stays as cross-turn background activity — the boundary
/// must not delete it.
#[test]
fn a_child_still_open_at_the_turn_boundary_stays_as_background_activity() {
    let mut s = opened();
    ask(&mut s, "问题 A");
    reduce(
        &mut s,
        Action::Runtime(child_update("c1", "Euclid", false, false, "还在跑", None)),
    );
    reduce(&mut s, Action::Runtime(RuntimeEvent::TurnCompleted));
    assert_eq!(
        s.team.children[0].status,
        ChildStatus::Unreported,
        "the turn ended with no terminal for this child"
    );

    ask(&mut s, "问题 B");
    assert!(
        live_has_child(&s, "c1"),
        "an open cross-turn child is background activity, not history"
    );
}

/// A child the current turn spawned is live activity.
#[test]
fn the_current_turns_child_is_live_activity() {
    let mut s = opened();
    ask(&mut s, "问题 A");
    reduce(
        &mut s,
        Action::Runtime(child_update("c1", "Euclid", false, false, "task A", None)),
    );
    reduce(
        &mut s,
        Action::Runtime(child_update("c1", "Euclid", true, true, "done", None)),
    );
    reduce(&mut s, Action::Runtime(RuntimeEvent::TurnCompleted));

    ask(&mut s, "问题 B");
    assert!(s.team.children.is_empty());
    reduce(
        &mut s,
        Action::Runtime(child_update("d1", "Newton", false, false, "task B", None)),
    );
    assert!(live_has_child(&s, "d1"), "the current turn's child is live");
    assert!(!live_has_child(&s, "c1"), "the previous turn's is not");
    assert!(s.team.surface_visible(s.elapsed_secs));
}

/// What the user sees: the activity strip is the current execution area. It
/// offers details while the child is running, collapses once the team settles,
/// and leaves the durable history in the transcript for the next turn.
#[test]
fn the_activity_strip_shows_the_child_in_its_turn_and_not_in_the_next() {
    let mut s = opened();
    ask(&mut s, "问题 A");
    reduce(
        &mut s,
        Action::Runtime(child_update(
            "c1",
            "Euclid",
            false,
            false,
            "你在 CodeLeveler 仓库中加固 extract 模块。",
            None,
        )),
    );
    let running = rendered(&mut s, 120, 40);
    assert!(
        strip_has_activity_row(&running, "Euclid"),
        "the strip offers child details while it is running:\n{running}"
    );

    reduce(
        &mut s,
        Action::Runtime(child_update("c1", "Euclid", true, true, "完成", None)),
    );
    let settled = rendered(&mut s, 120, 40);
    assert!(
        settled.replace(' ', "").contains("1个Agent已完成"),
        "a settled team collapses to one terminal line:\n{settled}"
    );
    assert!(
        !strip_has_activity_row(&settled, "Euclid"),
        "settled children no longer advertise a live detail action:\n{settled}"
    );

    reduce(&mut s, Action::Runtime(RuntimeEvent::TurnCompleted));
    ask(&mut s, "问题 B");
    let turn2 = rendered(&mut s, 120, 40);
    assert!(
        !strip_has_activity_row(&turn2, "Euclid"),
        "the previous turn's terminal child must leave the strip:\n{turn2}"
    );
    assert!(
        turn2.contains("Euclid"),
        "the transcript keeps the history:\n{turn2}"
    );
}

/// A background shell task is a different lifecycle: it may genuinely
/// outlive the turn that started it, so the boundary must not touch it.
#[test]
fn a_cross_turn_background_task_keeps_running_into_the_next_turn() {
    let mut s = opened();
    ask(&mut s, "问题 A");
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::BackgroundTaskStarted {
            task_id: "bg1".into(),
            program: "cargo".into(),
            args: vec!["test".into()],
            pid: None,
        }),
    );
    reduce(&mut s, Action::Runtime(RuntimeEvent::TurnCompleted));

    ask(&mut s, "问题 B");
    assert!(
        s.background_task_labels.contains_key("bg1"),
        "a running background task is not the previous turn's history"
    );
    let frame = rendered(&mut s, 120, 40);
    assert!(
        strip_has_activity_row(&frame, "后台 1"),
        "the background task still shows as live activity (a count cell, not \
         its raw command):\n{frame}"
    );
    assert!(
        !strip_has_activity_row(&frame, "cargo test"),
        "the strip never names the command:\n{frame}"
    );
}

#[test]
fn a_reconnect_keeps_an_unlisted_running_task_as_unknown() {
    let mut s = opened();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::BackgroundTaskStarted {
            task_id: "terminal-before-reconnect".into(),
            program: "false".into(),
            args: vec![],
            pid: None,
        }),
    );
    let mut snap = snapshot();
    snap.active_background_tasks = vec![leveler_client_protocol::UiActiveBackgroundTask {
        task_id: "still-running".into(),
        program: "cargo".into(),
        args: vec!["test".into()],
        elapsed_ms: 4_000,
        pid: None,
        ready_evidence: None,
        lifetime: None,
    }];

    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionOpened { session: snap }),
    );

    // The runtime's list is authoritative for what RUNS, not for what the
    // process that hosted the missing task did. With no durable record, its
    // terminal state cannot be attributed: keeping it Unknown is the only
    // answer that neither invents a failure nor claims work that may still be
    // alive has stopped.
    assert!(
        s.background_task_labels
            .get("terminal-before-reconnect")
            .is_some_and(|task| {
                !task.is_running()
                    && task.outcome() == leveler_tui::state::BackgroundOutcome::Unknown
            }),
        "a vanished running task keeps an open state instead of disappearing"
    );
    assert!(
        s.background_task_labels
            .get("still-running")
            .is_some_and(|task| task.is_running())
    );
}

#[test]
fn lag_reconciliation_keeps_a_missed_terminal_task_as_unknown() {
    let mut s = opened();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::BackgroundTaskStarted {
            task_id: "missed-terminal".into(),
            program: "false".into(),
            args: vec![],
            pid: None,
        }),
    );
    s.activity_selected = Some(leveler_tui::activity::ActivityId::Background(
        "missed-terminal".into(),
    ));
    s.activity_open = Some(leveler_tui::activity::ActivityId::Background(
        "missed-terminal".into(),
    ));
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::BackgroundTasksReconciled {
            tasks: vec![leveler_client_protocol::UiActiveBackgroundTask {
                task_id: "still-running".into(),
                program: "cargo".into(),
                args: vec!["check".into()],
                elapsed_ms: 2_000,
                pid: None,
                ready_evidence: None,
                lifetime: None,
            }],
        }),
    );

    assert!(
        s.background_task_labels
            .get("missed-terminal")
            .is_some_and(|task| {
                !task.is_running()
                    && task.outcome() == leveler_tui::state::BackgroundOutcome::Unknown
            }),
        "a missed terminal event leaves an open state, not a deleted row"
    );
    assert!(
        s.background_task_labels
            .get("still-running")
            .is_some_and(|task| task.is_running())
    );
    // The row is still there, so a detail the user had open is still about a
    // real row: the reconcile must not close it.
    assert!(s.activity_selected.is_some());
    assert!(s.activity_open.is_some());
}

/// Reopening a session must not rebuild a settled child as current activity,
/// and replaying its history must still show it.
#[test]
fn reopening_and_replaying_never_make_a_settled_child_current_activity() {
    let mut s = state();
    let mut snap = snapshot();
    snap.children = vec![UiChildAgent {
        id: "c1".into(),
        nickname: "Euclid".into(),
        role: "explorer".into(),
        profile_id: None,
        read_only: true,
        agent: None,
        title: None,
        purpose: "你在 CodeLeveler 仓库中加固 extract 模块。".into(),
        state: UiChildState::Settled,
        ok: true,
        background: true,
        scope: Vec::new(),
        resumes: 0,
        outcome: None,
        stop: None,
        limit: None,
        summary: Some("完成".into()),
        input_tokens: 10,
        output_tokens: 5,
        cost_usd_micros: None,
    }];
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionOpened { session: snap }),
    );
    assert!(
        !live_has_child(&s, "c1"),
        "settled history belongs to the transcript, not the live team"
    );

    // The durable history replay (the real gate: this client's own query) shows
    // the child without reopening it as activity.
    let query_id = leveler_client_protocol::CommandId::generate();
    s.history_query = Some(query_id.clone());
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionHistoryLoaded {
            query_id: Some(query_id),
            session_id: SessionId::new("s1"),
            omitted_turns: 0,
            entries: vec![
                UiHistoryEntry {
                    at: None,
                    turn_elapsed_ms: 0,
                    turn_start: true,
                    event: child_update("c1", "Euclid", false, false, "task", None),
                },
                UiHistoryEntry {
                    at: None,
                    turn_elapsed_ms: 1500,
                    turn_start: false,
                    event: child_update("c1", "Euclid", true, true, "done", None),
                },
            ],
        }),
    );
    assert!(
        history_has_child(&s, "c1"),
        "the replayed history keeps the child"
    );
    assert!(
        !live_has_child(&s, "c1"),
        "replay must not turn history into current activity"
    );
}

/// A session switch must not carry the previous session's open Activity Detail
/// into a session that never had that task.
#[test]
fn switching_sessions_drops_the_previous_activity_detail() {
    let mut s = opened();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::BackgroundTaskStarted {
            task_id: "bg-2".into(),
            program: "cargo".into(),
            args: vec!["test".into()],
            pid: None,
        }),
    );
    s.activity_selected = Some(leveler_tui::activity::ActivityId::Background("bg-2".into()));
    s.activity_open = Some(leveler_tui::activity::ActivityId::Background("bg-2".into()));
    s.active_screen = leveler_tui::screen::Screen::Activity;

    let mut other = snapshot();
    other.id = SessionId::new("s2");
    other.active_background_tasks = vec![leveler_client_protocol::UiActiveBackgroundTask {
        task_id: "bg-2".into(),
        program: "cargo".into(),
        args: vec!["test".into()],
        elapsed_ms: 1_000,
        pid: None,
        ready_evidence: None,
        lifetime: None,
    }];
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionOpened { session: other }),
    );

    assert_eq!(s.session_id, SessionId::new("s2"));
    assert!(
        s.activity_open.is_none(),
        "the previous session's detail must not stay open"
    );
    assert!(
        s.activity_selected.is_none(),
        "the previous session's selection must not stay"
    );
}
