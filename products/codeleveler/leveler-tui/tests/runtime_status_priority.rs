//! Runtime status priority, retry/error presentation, exclusive blocking chrome
//! and restore-without-reset, driven through the public reducer and real frame.

use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use leveler_client_protocol::{
    ApprovalId, ClientCommand, FailureCategory, FailureDelivery, FailureRetryability,
    FailureSource, ModelRef, NotificationLevel, PermissionContract, PermissionProfile,
    PlanStepStatus, RuntimeEvent, RuntimeLinkFailure, RuntimeLinkFailureKind, RuntimeLinkState,
    RuntimeStatus, SessionId, UiActivityKind, UiApprovalRequest, UiFailure, UiPlan, UiPlanState,
    UiPlanStep, UiSessionSnapshot, UiStartupRecovery,
};
use leveler_model::TransportFault;
use leveler_tui::action::{Action, Effect};
use leveler_tui::reducer::reduce;
use leveler_tui::state::{AppState, BackgroundTaskChrome, Boot, Notification, RuntimeLinkView};
use leveler_tui::theme::Theme;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::style::Color;
use unicode_width::UnicodeWidthStr;

fn plan() -> UiPlan {
    UiPlan {
        steps: vec![
            UiPlanStep {
                index: 0,
                description: "步骤一".into(),
                status: PlanStepStatus::Done,
            },
            UiPlanStep {
                index: 1,
                description: "步骤二".into(),
                status: PlanStepStatus::Running,
            },
        ],
        state: UiPlanState::Active,
    }
}

fn busy_state_with(locale: leveler_tui::Locale, theme: Theme) -> AppState {
    let mut s = AppState::new(
        theme,
        Boot {
            session_id: SessionId::new("s1"),
            user: "u".into(),
            version: "0.1.0".into(),
            show_welcome: false,
            draft_path: None,
            history_path: None,
            context_window: 200_000,
            locale,
            untrusted_config: Vec::new(),
            model_notice: None,
            thinking: None,
        },
    );
    s.status = RuntimeStatus::Busy;
    s.plan = Some(plan());
    s.elapsed_secs = 12;
    s.turn_tool_calls = 3;
    s.token_input = 12_000;
    s.token_output = 800;
    s.activity = Some(state_activity(locale));
    s.background_task_labels
        .insert("bg".into(), BackgroundTaskChrome::running("make up", 0));
    // A real session has conversation content; an empty transcript paints the
    // first-run welcome card instead of the workbench.
    s.transcript.push_note("status probe".into());
    s
}

fn state_activity(locale: leveler_tui::Locale) -> String {
    match locale {
        leveler_tui::Locale::Zh => "运行 cargo test".into(),
        leveler_tui::Locale::En => "Running cargo test".into(),
    }
}

fn busy_state(locale: leveler_tui::Locale) -> AppState {
    busy_state_with(locale, Theme::dark())
}

fn failure(category: FailureCategory) -> UiFailure {
    UiFailure {
        category,
        source: FailureSource::Provider,
        provider: Some("mock".into()),
        model: Some("mock-a".into()),
        provider_code: None,
        request_id: None,
        transport_fault: None,
        status: None,
        retries: None,
        retryability: FailureRetryability::Safe,
        delivery: FailureDelivery::NotSent,
        summary: "server summary".into(),
        detail: "raw diagnostic".into(),
    }
}

struct Painted {
    lines: Vec<String>,
    cells: Vec<Vec<(String, Option<Color>)>>,
}

fn paint(state: &mut AppState, width: u16, height: u16) -> Painted {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    terminal
        .draw(|frame| leveler_tui::render::render(frame, state))
        .unwrap();
    let buf = terminal.backend().buffer();
    let mut lines = Vec::new();
    let mut cells = Vec::new();
    for y in 0..buf.area.height {
        let mut line = String::new();
        let mut row = Vec::new();
        let mut x = 0;
        while x < buf.area.width {
            let cell = buf.cell((x, y)).unwrap();
            let sym = cell.symbol().to_string();
            line.push_str(&sym);
            row.push((sym.clone(), Some(cell.fg)));
            x += UnicodeWidthStr::width(sym.as_str()).max(1) as u16;
        }
        lines.push(line);
        cells.push(row);
    }
    Painted { lines, cells }
}

fn text(p: &Painted) -> String {
    p.lines.join("\n")
}

fn row_of(p: &Painted, needle: &str) -> usize {
    p.lines
        .iter()
        .position(|line| line.contains(needle))
        .unwrap_or_else(|| panic!("`{needle}` not found:\n{}", text(p)))
}

fn warning_rows(p: &Painted, color: Color) -> Vec<usize> {
    let mut rows = Vec::new();
    for (y, line) in p.lines.iter().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        if p.cells[y]
            .iter()
            .any(|(sym, fg)| !sym.trim().is_empty() && *fg == Some(color))
        {
            rows.push(y);
        }
    }
    rows
}

fn assert_row_color(p: &Painted, y: usize, color: Color) {
    for (sym, fg) in &p.cells[y] {
        if sym.trim().is_empty() {
            continue;
        }
        assert_eq!(
            *fg,
            Some(color),
            "row {y} symbol {sym:?} must use semantic color {color:?}: {:?}",
            p.lines[y]
        );
    }
}

fn retry_event(attempt: u32, max: u32, delay_ms: u64, failure: Option<UiFailure>) -> Action {
    Action::Runtime(RuntimeEvent::ModelRetrying {
        attempt,
        max_attempts: max,
        delay_ms,
        failure,
    })
}

fn key(code: KeyCode) -> Action {
    Action::Key(KeyEvent::new(code, KeyModifiers::empty()))
}

fn approval_request(id: &str) -> UiApprovalRequest {
    UiApprovalRequest {
        grant: None,
        requires_human_consent: false,
        id: ApprovalId::new(id),
        tool: "run_command".into(),
        summary: "git push".into(),
        command: Some("git push".into()),
        risks: vec!["network".into()],
        reason_code: None,
        call_id: None,
        always_persists: true,
    }
}

fn assert_restored_chrome(p: &Painted, locale: leveler_tui::Locale) {
    let screen = text(p);
    assert!(screen.contains("计划 1/2"), "{screen}");
    assert!(screen.contains("12s"), "{screen}");
    assert!(
        screen.contains("3 次工具") || screen.contains("3 tool"),
        "{screen}"
    );
    assert!(screen.contains("↑12,000 ↓800"), "{screen}");
    assert!(
        screen.contains("200k") || screen.contains("194k"),
        "{screen}"
    );
    assert!(
        screen.contains("make up") || screen.contains("后台 1") || screen.contains("1 background"),
        "{screen}"
    );
    let _ = locale;
}

fn assert_normal_chrome(p: &Painted, locale: leveler_tui::Locale) {
    assert_restored_chrome(p, locale);
    assert!(
        text(p).contains(state_activity(locale).as_str()),
        "normal activity restored:\n{}",
        text(p)
    );
}

fn assert_blocking_chrome_hidden(p: &Painted) {
    let screen = text(p);
    assert!(!screen.contains("计划 1/2"), "plan hidden:\n{screen}");
    assert!(!screen.contains("3 次工具"), "tool count hidden:\n{screen}");
    assert!(!screen.contains("↑12,000"), "tokens hidden:\n{screen}");
    assert!(
        !screen.contains("200k") && !screen.contains("194k"),
        "context gauge hidden:\n{screen}"
    );
    assert!(
        !screen.contains("后台 1"),
        "background count hidden:\n{screen}"
    );
}

#[test]
fn retry_then_recovered_restores_plan_and_stats_without_reset() {
    let mut s = busy_state(leveler_tui::Locale::Zh);
    let before = paint(&mut s, 120, 34);
    assert_normal_chrome(&before, leveler_tui::Locale::Zh);
    assert_eq!(
        warning_rows(&before, s.theme.status.warning),
        Vec::<usize>::new(),
        "normal state is not warning"
    );

    let mut f = failure(FailureCategory::RateLimit);
    f.status = Some(429);
    reduce(&mut s, retry_event(1, 3, 5_000, Some(f)));
    let during = paint(&mut s, 120, 34);
    let retry_rows = warning_rows(&during, s.theme.status.warning);
    assert_eq!(retry_rows.len(), 1, "one retry row:\n{}", text(&during));
    assert_row_color(&during, retry_rows[0], s.theme.status.warning);
    let line = &during.lines[retry_rows[0]];
    assert!(
        line.contains("请求频率受限 (HTTP 429) · 重试 1/3 · "),
        "{line}"
    );
    assert!(line.contains("s 后重试"), "countdown shown: {line}");
    assert_eq!(
        text(&during).matches("重试 1/3").count(),
        1,
        "no duplicate retry line"
    );
    assert_blocking_chrome_hidden(&during);
    assert!(!text(&during).contains("等待模型"));
    assert!(
        text(&during).contains('❯') || text(&during).contains('╭'),
        "input stays visible"
    );

    // Countdown follows the runtime's announced instant.
    if let Some(rc) = s.reconnecting.as_mut() {
        rc.retry_at = Instant::now() + Duration::from_secs(2);
    }
    let ticked = paint(&mut s, 120, 34);
    assert!(
        text(&ticked).contains("1s 后重试"),
        "countdown updates:\n{}",
        text(&ticked)
    );

    // A fresh attempt begins: brief green confirmation, statistics untouched.
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::AssistantAttemptReset { message_id: None }),
    );
    assert_eq!(s.elapsed_secs, 12);
    assert_eq!(s.turn_tool_calls, 3);
    assert_eq!((s.token_input, s.token_output), (12_000, 800));
    let recovered = paint(&mut s, 120, 34);
    assert!(!text(&recovered).contains("请求频率受限"));
    let recovered_row = row_of(&recovered, "已恢复");
    assert_eq!(
        recovered.cells[recovered_row]
            .iter()
            .find(|(sym, _)| sym == "已")
            .and_then(|(_, fg)| *fg),
        Some(s.theme.status.success)
    );
    assert_restored_chrome(&recovered, leveler_tui::Locale::Zh);

    // After the confirmation window the ordinary blue Info model wait returns.
    s.reconnected_until = Some(Instant::now() - Duration::from_secs(1));
    let normal = paint(&mut s, 120, 34);
    assert!(!text(&normal).contains("已恢复"));
    let activity_row = row_of(&normal, "等待模型");
    let label_fg = normal.cells[activity_row]
        .iter()
        .find(|(sym, _)| sym == "等")
        .and_then(|(_, fg)| *fg);
    assert_eq!(label_fg, Some(s.theme.status.info));
    assert_restored_chrome(&normal, leveler_tui::Locale::Zh);
    assert_eq!(s.elapsed_secs, 12);
    assert_eq!(s.turn_tool_calls, 3);
    assert_eq!((s.token_input, s.token_output), (12_000, 800));
}

#[test]
fn continuous_retries_replace_one_row_and_final_failure_is_red_with_real_code() {
    let mut s = busy_state(leveler_tui::Locale::Zh);
    let mut f429 = failure(FailureCategory::RateLimit);
    f429.status = Some(429);
    reduce(&mut s, retry_event(1, 3, 3_000, Some(f429)));
    let first = paint(&mut s, 120, 34);
    assert_eq!(text(&first).matches("重试 1/3").count(), 1);
    assert!(!text(&first).contains("重试 2/3"));

    let mut f503 = failure(FailureCategory::Provider);
    f503.status = Some(503);
    reduce(&mut s, retry_event(2, 3, 3_000, Some(f503)));
    let second = paint(&mut s, 120, 34);
    assert_eq!(
        text(&second).matches("重试 2/3").count(),
        1,
        "{}",
        text(&second)
    );
    assert!(text(&second).contains("模型服务暂时不可用 (HTTP 503)"));
    assert!(!text(&second).contains("重试 1/3"));
    assert_blocking_chrome_hidden(&second);

    let mut f500 = failure(FailureCategory::Provider);
    f500.status = Some(500);
    f500.provider_code = Some("internal_error".into());
    reduce(&mut s, retry_event(3, 3, 3_000, Some(f500.clone())));
    let third = paint(&mut s, 120, 34);
    assert_eq!(text(&third).matches("重试 3/3").count(), 1);
    assert!(
        text(&third).contains("HTTP 500"),
        "HTTP status wins as the factual code"
    );

    // Exhausted: final TurnFailed carries the real reason, status/code, retry
    // count and remains red; the retry countdown disappears.
    let mut final_failure = f500;
    final_failure.retries = Some(3);
    final_failure.detail = "upstream failed: sk-supersecret-value".into();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::TurnFailed {
            error: "upstream failed".into(),
            failure: Some(final_failure),
            recovery: None,
        }),
    );
    let failed = paint(&mut s, 120, 34);
    let screen = text(&failed);
    assert!(!screen.contains("重试 3/3"), "retry line gone:\n{screen}");
    assert!(!screen.contains("后重试"));
    // The transcript's terminal receipt keeps its historical facts; the input
    // chrome (plan bar, gauges, background count) yields to the blocking
    // failure, while the conversation keeps the plan's one compact record.
    assert!(s.plan_hit.is_none(), "the Plan bar yields:\n{screen}");
    assert_eq!(
        screen.matches("○ 计划 1/2 · 最后记录 ↗").count(),
        1,
        "one compact plan record remains reachable:\n{screen}"
    );
    assert!(
        !screen.contains("步骤一") && !screen.contains("步骤二"),
        "the archived plan stays compact:\n{screen}"
    );
    assert!(!screen.contains("↑12,000"), "{screen}");
    assert!(
        !screen.contains("200k") && !screen.contains("194k"),
        "{screen}"
    );
    assert!(!screen.contains("后台 1"), "{screen}");
    let status_row = row_of(&failed, "模型服务暂时不可用 (HTTP 500) · 已重试 3 次");
    assert!(!failed.lines[status_row].contains("次工具"), "{screen}");
    assert_row_color(&failed, status_row, s.theme.status.error);
    assert!(screen.contains("▸ ✗ 请求失败"), "{screen}");
    assert!(
        !screen.contains("sk-supersecret-value"),
        "secret must not reach the frame"
    );
    assert!(
        !screen.contains("upstream failed: sk-"),
        "detail starts collapsed"
    );

    // Expanding the failure block reveals sanitized facts only.
    let failure_row = row_of(&failed, "▸ ✗ 请求失败");
    reduce(
        &mut s,
        Action::Mouse(crossterm::event::MouseEvent {
            kind: crossterm::event::MouseEventKind::Down(crossterm::event::MouseButton::Left),
            column: 3,
            row: failure_row as u16,
            modifiers: KeyModifiers::empty(),
        }),
    );
    let expanded = paint(&mut s, 120, 40);
    let expanded_text = text(&expanded);
    assert!(expanded_text.contains("技术详情"), "{expanded_text}");
    assert!(expanded_text.contains("[redacted]"), "{expanded_text}");
    assert!(!expanded_text.contains("sk-supersecret-value"));
}

#[test]
fn no_code_is_omitted_and_structured_transport_codes_are_used() {
    let mut s = busy_state(leveler_tui::Locale::Zh);

    // Timeout with no structured code: omit the parentheses entirely.
    reduce(
        &mut s,
        retry_event(1, 4, 2_000, Some(failure(FailureCategory::Timeout))),
    );
    let timeout = paint(&mut s, 120, 34);
    let line = &timeout.lines[row_of(&timeout, "请求超时")];
    assert!(line.contains("请求超时 · 重试 1/4 · "), "{line}");
    assert!(!line.contains("HTTP"), "{line}");
    assert!(!line.contains("TIMEOUT"), "no invented error code: {line}");
    assert!(!line.contains('('), "absent code omitted: {line}");

    // Structured connection reset -> real transport code.
    let mut reset = failure(FailureCategory::Network);
    reset.delivery = FailureDelivery::Unknown;
    reset.transport_fault = Some(TransportFault::ConnectionReset);
    reduce(&mut s, retry_event(2, 4, 2_000, Some(reset)));
    let reset_frame = paint(&mut s, 120, 34);
    assert!(
        text(&reset_frame).contains("连接被重置 (CONNECTION_RESET) · 重试 2/4"),
        "{}",
        text(&reset_frame)
    );

    // Refused connection.
    let mut refused = failure(FailureCategory::Network);
    refused.transport_fault = Some(TransportFault::ConnectionRefused);
    reduce(&mut s, retry_event(3, 4, 2_000, Some(refused)));
    let refused_frame = paint(&mut s, 120, 34);
    assert!(
        text(&refused_frame).contains("无法连接模型服务 (CONNECTION_REFUSED) · 重试 3/4"),
        "{}",
        text(&refused_frame)
    );

    // Provider code when no HTTP status exists.
    let mut provider = failure(FailureCategory::Provider);
    provider.provider_code = Some("overloaded_error".into());
    reduce(&mut s, retry_event(4, 4, 2_000, Some(provider)));
    let provider_frame = paint(&mut s, 120, 34);
    assert!(
        text(&provider_frame).contains("模型服务暂时不可用 (overloaded_error) · 重试 4/4"),
        "{}",
        text(&provider_frame)
    );
    assert!(!text(&provider_frame).contains("overloaded_error) ("));

    // The terminal failure retains the same provider code without an HTTP
    // status, and omits the parentheses when the failure has no code at all.
    let mut final_provider = failure(FailureCategory::Provider);
    final_provider.provider_code = Some("overloaded_error".into());
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::TurnFailed {
            error: "overloaded".into(),
            failure: Some(final_provider),
            recovery: None,
        }),
    );
    let final_frame = paint(&mut s, 120, 34);
    assert!(
        text(&final_frame).contains("模型服务暂时不可用 (overloaded_error)"),
        "{}",
        text(&final_frame)
    );
}

#[test]
fn awaiting_user_supersedes_retry_and_link_then_restores_stats() {
    let mut s = busy_state(leveler_tui::Locale::Zh);
    let mut f = failure(FailureCategory::RateLimit);
    f.status = Some(429);
    reduce(&mut s, retry_event(1, 2, 3_000, Some(f)));
    assert!(text(&paint(&mut s, 120, 34)).contains("请求频率受限 (HTTP 429)"));

    // Link reconnect outranks and clears the stale model retry.
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::RuntimeLinkChanged {
            link: RuntimeLinkState::Reconnecting {
                attempt: 2,
                retry_in_ms: 4_000,
                max_attempts: Some(5),
            },
        }),
    );
    assert!(
        s.reconnecting.is_none(),
        "link break supersedes stale retry"
    );
    let link = paint(&mut s, 120, 34);
    let link_row = warning_rows(&link, s.theme.status.warning);
    assert_eq!(link_row.len(), 1, "{}", text(&link));
    assert_row_color(&link, link_row[0], s.theme.status.warning);
    assert!(
        text(&link).contains("与运行时的连接中断 · 重连 2/5 · "),
        "{}",
        text(&link)
    );
    assert!(!text(&link).contains("请求频率受限"));
    assert_blocking_chrome_hidden(&link);
    if let RuntimeLinkView::Reconnecting { retry_at, .. } = &mut s.link_status {
        *retry_at = Instant::now() + Duration::from_secs(2);
    }
    let link_tick = paint(&mut s, 120, 34);
    assert!(
        text(&link_tick).contains("1s 后重连"),
        "{}",
        text(&link_tick)
    );

    // Waiting for the user is the highest priority: the approval card owns
    // interaction and even the link line yields.
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ApprovalRequested {
            request: approval_request("a1"),
        }),
    );
    let approval = paint(&mut s, 120, 34);
    assert!(text(&approval).contains("git push"), "{}", text(&approval));
    assert!(!text(&approval).contains("与运行时的连接中断"));
    assert_blocking_chrome_hidden(&approval);
    assert!(!text(&approval).contains("运行 cargo test"));
    assert!(s.plan_hit.is_none());
    assert!(s.background_hit.is_none());
    assert!(s.issue_hit.is_none());

    // Ending the blocking states restores the original plan, clock and stats.
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ApprovalResolved {
            id: ApprovalId::new("a1"),
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::RuntimeReconnected {
            runtime_build: leveler_core::BuildIdentity::default(),
            runtime_restarted: Some(false),
        }),
    );
    s.notification = None;
    let restored = paint(&mut s, 120, 34);
    assert_restored_chrome(&restored, leveler_tui::Locale::Zh);
    assert!(text(&restored).contains("等待模型"));
    assert_eq!(s.elapsed_secs, 12);
    assert_eq!(s.turn_tool_calls, 3);
    assert_eq!((s.token_input, s.token_output), (12_000, 800));
}

#[test]
fn link_blocked_is_red_error_with_structured_code_and_restores_after_reconnect() {
    let mut s = busy_state(leveler_tui::Locale::Zh);
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::RuntimeLinkChanged {
            link: RuntimeLinkState::Unavailable {
                failure: RuntimeLinkFailure {
                    kind: RuntimeLinkFailureKind::AttemptsExhausted,
                    detail: "reconnect attempts exhausted".into(),
                    expected_build: None,
                    observed_build: None,
                    observed_protocol: None,
                },
            },
        }),
    );
    let blocked = paint(&mut s, 120, 34);
    let row = row_of(&blocked, "无法连接运行时 (attempts_exhausted)");
    assert_row_color(&blocked, row, s.theme.status.error);
    assert_blocking_chrome_hidden(&blocked);
    assert!(!text(&blocked).contains("运行 cargo test"));

    s.composer.replace("这条草稿还没发送");
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::RuntimeLinkChanged {
            link: RuntimeLinkState::Incompatible {
                failure: RuntimeLinkFailure {
                    kind: RuntimeLinkFailureKind::BuildMismatch,
                    detail: String::new(),
                    expected_build: None,
                    observed_build: None,
                    observed_protocol: None,
                },
            },
        }),
    );
    let mismatch = paint(&mut s, 120, 34);
    let row = row_of(&mismatch, "运行时版本不匹配 · Ctrl+Q 退出后可恢复会话");
    assert_row_color(&mismatch, row, s.theme.status.error);
    assert!(text(&mismatch).contains("这条草稿还没发送"));
    assert!(!text(&mismatch).contains("build_mismatch"));
    let narrow = paint(&mut s, 42, 34);
    assert!(text(&narrow).contains("运行时版本不匹配"));
    assert!(
        narrow.lines.concat().replace(' ', "").contains("恢复会话"),
        "{}",
        text(&narrow)
    );
    assert!(text(&narrow).contains("这条草稿还没发送"));

    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::RuntimeReconnected {
            runtime_build: leveler_core::BuildIdentity::default(),
            runtime_restarted: Some(false),
        }),
    );
    s.notification = None;
    let restored = paint(&mut s, 120, 34);
    assert_normal_chrome(&restored, leveler_tui::Locale::Zh);
    assert!(text(&restored).contains("这条草稿还没发送"));
    assert_eq!((s.elapsed_secs, s.turn_tool_calls), (12, 3));
    assert_eq!((s.token_input, s.token_output), (12_000, 800));
}

#[test]
fn build_mismatch_can_close_the_client_with_its_composer_draft_intact() {
    let mut s = busy_state(leveler_tui::Locale::En);
    s.runtime_outlives_client = true;
    s.runtime_connected = true;
    s.status = RuntimeStatus::Idle;
    s.composer.replace("keep this draft");
    let quit = Action::Key(KeyEvent::new(KeyCode::Char('q'), KeyModifiers::CONTROL));
    assert!(reduce(&mut s, quit.clone()).is_empty());
    assert!(s.running);

    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::RuntimeLinkChanged {
            link: RuntimeLinkState::Incompatible {
                failure: RuntimeLinkFailure {
                    kind: RuntimeLinkFailureKind::BuildMismatch,
                    detail: String::new(),
                    expected_build: None,
                    observed_build: None,
                    observed_protocol: None,
                },
            },
        }),
    );
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert!(
        !effects
            .iter()
            .any(|effect| matches!(effect, Effect::Submit { .. }))
    );
    assert_eq!(s.composer.text(), "keep this draft");
    assert!(reduce(&mut s, quit).is_empty());
    assert!(!s.running);
    assert_eq!(s.composer.text(), "keep this draft");
}

#[test]
fn medium_progress_is_blue_info_exclusive_and_restores_on_normal_events() {
    let mut s = busy_state(leveler_tui::Locale::Zh);

    // Compaction
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::AgentActivity {
            label: "压缩上下文中…".into(),
            kind: Some(UiActivityKind::Compaction),
        }),
    );
    let compact = paint(&mut s, 120, 34);
    let row = row_of(&compact, "压缩上下文中…");
    assert_row_color(&compact, row, s.theme.status.info);
    assert_blocking_chrome_hidden(&compact);
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::AssistantMessageStarted {
            message_id: leveler_client_protocol::MessageId::new("m1"),
        }),
    );
    let after_compact = paint(&mut s, 120, 34);
    assert_restored_chrome(&after_compact, leveler_tui::Locale::Zh);
    assert!(text(&after_compact).contains("等待模型"));
    assert_eq!((s.elapsed_secs, s.turn_tool_calls), (12, 3));
    assert_eq!((s.token_input, s.token_output), (12_000, 800));

    // ContextCompacted clears the medium focus and restores plan/clock.
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::AgentActivity {
            label: "压缩上下文中…".into(),
            kind: Some(UiActivityKind::Compaction),
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ContextCompacted { from: 50, to: 10 }),
    );
    assert!(s.activity_kind.is_none());
    let after_fold = paint(&mut s, 120, 34);
    assert!(
        text(&after_fold).contains("计划 1/2"),
        "{}",
        text(&after_fold)
    );
    assert!(text(&after_fold).contains("12s"), "{}", text(&after_fold));
    assert_eq!(
        (s.token_input, s.token_output),
        (0, 0),
        "compaction itself resets the token ledger (runtime truth), not the UI"
    );
    // Next round usage is reported by the runtime's next settled round.
    s.token_input = 12_000;
    s.token_output = 800;

    // Recovery
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::GoalRecovery {
            attempt: 2,
            max_attempts: 3,
        }),
    );
    let recovery = paint(&mut s, 120, 34);
    let row = row_of(&recovery, "正在恢复任务 · 第 2/3 次");
    assert_row_color(&recovery, row, s.theme.status.info);
    assert_blocking_chrome_hidden(&recovery);
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::AssistantMessageStarted {
            message_id: leveler_client_protocol::MessageId::new("m2"),
        }),
    );
    let after_recovery = paint(&mut s, 120, 34);
    assert_restored_chrome(&after_recovery, leveler_tui::Locale::Zh);
    assert!(text(&after_recovery).contains("等待模型"));

    // Initialization / startup recovery
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::StartupRecovery {
            recovery: UiStartupRecovery {
                running: true,
                failures: Vec::new(),
                recovered_tasks: 0,
                unresolved_intents: 0,
            },
        }),
    );
    let init = paint(&mut s, 120, 34);
    let row = row_of(&init, "正在恢复后台任务…");
    assert_row_color(&init, row, s.theme.status.info);
    assert_blocking_chrome_hidden(&init);
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::StartupRecovery {
            recovery: UiStartupRecovery {
                running: false,
                failures: Vec::new(),
                recovered_tasks: 0,
                unresolved_intents: 0,
            },
        }),
    );
    let after_init = paint(&mut s, 120, 34);
    assert_restored_chrome(&after_init, leveler_tui::Locale::Zh);
    assert!(text(&after_init).contains("等待模型"));
    assert_eq!((s.elapsed_secs, s.turn_tool_calls), (12, 3));
    assert_eq!((s.token_input, s.token_output), (12_000, 800));
}

#[test]
fn nonblocking_warning_is_a_light_notice_that_never_preempts_normal_status() {
    let mut s = busy_state(leveler_tui::Locale::Zh);
    s.notification = Some(Notification {
        level: NotificationLevel::Warning,
        message: "自动续跑已停止".into(),
    });
    let p = paint(&mut s, 120, 34);
    let screen = text(&p);
    assert!(screen.contains("⚠ 自动续跑已停止"), "{screen}");
    assert_normal_chrome(&p, leveler_tui::Locale::Zh);
    assert!(
        s.plan_hit.is_some(),
        "plan remains visible under a light notice"
    );
    assert!(s.background_hit.is_some());
    let activity_row = row_of(&p, "运行 cargo test");
    assert_eq!(
        p.cells[activity_row]
            .iter()
            .find(|(sym, _)| sym == "运")
            .and_then(|(_, fg)| *fg),
        Some(s.theme.status.info)
    );
}

#[test]
fn narrow_terminal_wraps_retry_keeping_all_facts_and_resize_recomputes() {
    let mut s = busy_state(leveler_tui::Locale::Zh);
    let mut f = failure(FailureCategory::RateLimit);
    f.status = Some(429);
    reduce(&mut s, retry_event(2, 10, 6_000, Some(f)));

    let wide = paint(&mut s, 120, 34);
    let wide_rows = warning_rows(&wide, s.theme.status.warning);
    assert_eq!(
        wide_rows.len(),
        1,
        "wide retry is one row:\n{}",
        text(&wide)
    );
    assert!(wide.lines[wide_rows[0]].contains("请求频率受限 (HTTP 429) · 重试 2/10 · "));

    let narrow = paint(&mut s, 32, 34);
    let narrow_rows = warning_rows(&narrow, s.theme.status.warning);
    assert!(
        narrow_rows.len() >= 2,
        "narrow retry wraps instead of truncating:\n{}",
        text(&narrow)
    );
    for row in &narrow_rows {
        assert_row_color(&narrow, *row, s.theme.status.warning);
        assert!(UnicodeWidthStr::width(narrow.lines[*row].trim_end()) <= 32);
    }
    let squeezed: String = narrow_rows
        .iter()
        .map(|row| narrow.lines[*row].as_str())
        .collect::<String>()
        .split_whitespace()
        .collect();
    for fact in ["请求频率受限", "(HTTP", "429)", "重试", "2/10", "后重试"] {
        assert!(
            squeezed.contains(fact),
            "wrapped status lost {fact:?}: {squeezed}"
        );
    }
    assert_blocking_chrome_hidden(&narrow);
    assert!(
        text(&narrow).contains('╭'),
        "input remains on narrow screen"
    );

    let restored = paint(&mut s, 120, 34);
    let restored_rows = warning_rows(&restored, s.theme.status.warning);
    assert_eq!(
        restored_rows.len(),
        1,
        "resize back restores one row:\n{}",
        text(&restored)
    );
    assert!(restored.lines[restored_rows[0]].contains("请求频率受限 (HTTP 429) · 重试 2/10 · "));
    assert!(text(&restored).contains('╭'), "input remains after resize");
}

#[test]
fn locales_and_semantic_theme_tokens_are_reused_without_hardcoded_colors() {
    // English locale uses the same structured facts in English wording.
    let mut en = busy_state_with(leveler_tui::Locale::En, Theme::light());
    let mut f = failure(FailureCategory::RateLimit);
    f.status = Some(429);
    reduce(&mut en, retry_event(2, 10, 4_000, Some(f)));
    let p = paint(&mut en, 120, 34);
    let rows = warning_rows(&p, en.theme.status.warning);
    assert_eq!(rows.len(), 1, "{}", text(&p));
    assert_row_color(&p, rows[0], en.theme.status.warning);
    assert!(
        text(&p).contains("Rate limited (HTTP 429) · retry 2/10 · retry in "),
        "{}",
        text(&p)
    );
    assert!(!text(&p).contains("请求频率受限"));

    // Light theme uses its own semantic token.
    let mut light = busy_state_with(leveler_tui::Locale::Zh, Theme::light());
    let mut f = failure(FailureCategory::Provider);
    f.status = Some(503);
    reduce(&mut light, retry_event(1, 3, 3_000, Some(f)));
    let p = paint(&mut light, 120, 34);
    let rows = warning_rows(&p, light.theme.status.warning);
    assert_eq!(rows.len(), 1);
    assert_row_color(&p, rows[0], light.theme.status.warning);

    // A custom semantic token is honored; no hardcoded RGB path overrides it.
    let mut custom_theme = Theme::dark();
    custom_theme.status.warning = Color::Rgb(177, 151, 11);
    let mut custom = busy_state_with(leveler_tui::Locale::Zh, custom_theme);
    let mut f = failure(FailureCategory::RateLimit);
    f.status = Some(429);
    reduce(&mut custom, retry_event(1, 3, 3_000, Some(f)));
    let p = paint(&mut custom, 120, 34);
    let rows = warning_rows(&p, Color::Rgb(177, 151, 11));
    assert_eq!(rows.len(), 1, "custom warning token drives the retry row");
    assert_row_color(&p, rows[0], Color::Rgb(177, 151, 11));
}

#[test]
fn esc_during_retry_requests_interrupt_and_terminal_clears_retry() {
    let mut s = busy_state(leveler_tui::Locale::Zh);
    let mut f = failure(FailureCategory::Timeout);
    f.status = None;
    reduce(&mut s, retry_event(1, 5, 5_000, Some(f)));
    let effects = reduce(&mut s, key(KeyCode::Esc));
    assert!(
        effects.iter().any(|effect| matches!(
            effect,
            Effect::Send(ClientCommand::InterruptCurrentTurn { .. })
        )),
        "Esc during retry still drives the runtime interrupt: {effects:?}"
    );
    assert!(s.turn_cancel_requested);
    let during = paint(&mut s, 120, 34);
    assert!(
        text(&during).contains("正在停止当前任务"),
        "{}",
        text(&during)
    );
    assert!(
        text(&during).contains("请求超时 · 重试 1/5"),
        "{}",
        text(&during)
    );
    assert_blocking_chrome_hidden(&during);

    reduce(&mut s, Action::Runtime(RuntimeEvent::TurnCancelled));
    assert!(s.reconnecting.is_none());
    assert!(s.reconnected_until.is_none());
    assert_eq!(s.status, RuntimeStatus::Idle);
    let after = paint(&mut s, 120, 34);
    assert!(!text(&after).contains("重试 1/5"));
    assert!(!text(&after).contains("请求超时"));
}

#[test]
fn late_retry_events_cannot_resurrect_settled_or_disconnected_state() {
    // After a terminal, a late retry must not restart the turn or counters.
    let mut s = busy_state(leveler_tui::Locale::Zh);
    reduce(&mut s, Action::Runtime(RuntimeEvent::TurnCompleted));
    assert_eq!(s.status, RuntimeStatus::Idle);
    let settled = s.settled_turns;
    reduce(
        &mut s,
        retry_event(1, 3, 3_000, Some(failure(FailureCategory::Timeout))),
    );
    assert!(s.reconnecting.is_none());
    assert_eq!(s.status, RuntimeStatus::Idle);
    assert_eq!(s.settled_turns, settled);
    let p = paint(&mut s, 120, 34);
    assert!(!text(&p).contains("请求超时"));
    assert!(!text(&p).contains("后重试"));

    // After a failed turn, a late retry cannot revive it.
    let mut failed = busy_state(leveler_tui::Locale::Zh);
    reduce(
        &mut failed,
        Action::Runtime(RuntimeEvent::TurnFailed {
            error: "boom".into(),
            failure: Some(failure(FailureCategory::Provider)),
            recovery: None,
        }),
    );
    assert_eq!(failed.status, RuntimeStatus::Error);
    reduce(
        &mut failed,
        retry_event(1, 3, 3_000, Some(failure(FailureCategory::Timeout))),
    );
    assert!(failed.reconnecting.is_none());
    assert_eq!(failed.status, RuntimeStatus::Error);
    let p = paint(&mut failed, 120, 34);
    assert!(!text(&p).contains("后重试"));
    assert!(text(&p).contains("✕"));

    // While the transport link is down, a late session retry is stale.
    let mut link_down = busy_state(leveler_tui::Locale::Zh);
    reduce(
        &mut link_down,
        Action::Runtime(RuntimeEvent::RuntimeLinkChanged {
            link: RuntimeLinkState::Reconnecting {
                attempt: 1,
                retry_in_ms: 2_000,
                max_attempts: Some(3),
            },
        }),
    );
    reduce(
        &mut link_down,
        retry_event(1, 3, 3_000, Some(failure(FailureCategory::Timeout))),
    );
    assert!(link_down.reconnecting.is_none());
    let p = paint(&mut link_down, 120, 34);
    assert!(text(&p).contains("与运行时的连接中断 · 重连 1/3"));
    assert!(!text(&p).contains("请求超时"));
    assert_blocking_chrome_hidden(&p);
}

fn snapshot(
    status: &str,
    plan: Option<UiPlan>,
    recovery: Option<UiStartupRecovery>,
) -> UiSessionSnapshot {
    UiSessionSnapshot {
        identity: None,
        history: None,
        id: SessionId::new("s1"),
        execution_workspace: None,
        repository: Some("/repo".into()),
        task_status: None,
        task_terminal: None,
        goal: String::new(),
        title: None,
        model: ModelRef::parse("mock/mock-a"),
        configured_model: None,
        model_switch: None,
        mode: PermissionProfile::Assisted,
        permission_contract: PermissionContract::V1,
        branch: Some("main".into()),
        status: status.into(),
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
        plan,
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
        startup_recovery: recovery,
    }
}

#[test]
fn session_resume_clears_stale_retry_and_promotes_running_recovery_over_plan() {
    let mut s = busy_state(leveler_tui::Locale::Zh);
    let mut f = failure(FailureCategory::RateLimit);
    f.status = Some(429);
    reduce(&mut s, retry_event(1, 3, 3_000, Some(f)));
    assert!(s.reconnecting.is_some());

    // A resumed/live snapshot with startup recovery running and an active
    // plan: the medium initialization state hides the plan until it settles,
    // then the plan returns from the same snapshot state.
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionOpened {
            session: snapshot(
                "running",
                Some(plan()),
                Some(UiStartupRecovery {
                    running: true,
                    failures: Vec::new(),
                    recovered_tasks: 0,
                    unresolved_intents: 0,
                }),
            ),
        }),
    );
    assert!(
        s.reconnecting.is_none(),
        "resume does not keep a stale retry"
    );
    let init = paint(&mut s, 120, 34);
    let row = row_of(&init, "正在恢复后台任务…");
    assert_row_color(&init, row, s.theme.status.info);
    assert!(!text(&init).contains("计划 1/2"), "{}", text(&init));
    assert!(!text(&init).contains("请求频率受限"));

    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::StartupRecovery {
            recovery: UiStartupRecovery {
                running: false,
                failures: Vec::new(),
                recovered_tasks: 0,
                unresolved_intents: 0,
            },
        }),
    );
    let restored = paint(&mut s, 120, 34);
    assert!(text(&restored).contains("计划 1/2"), "{}", text(&restored));
    assert!(s.reconnecting.is_none());

    // An idle resumed snapshot settles the previous busy/error state.
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionOpened {
            session: snapshot("idle", None, None),
        }),
    );
    assert_eq!(s.status, RuntimeStatus::Idle);
    assert!(s.reconnecting.is_none());
    assert!(s.activity_kind.is_none());
    let idle = paint(&mut s, 120, 34);
    assert!(!text(&idle).contains("恢复后台任务"));
    assert!(!text(&idle).contains("后重试"));
}

#[test]
fn session_resume_snapshot_clears_link_reconnect_indicator() {
    let mut s = busy_state(leveler_tui::Locale::Zh);
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::RuntimeLinkChanged {
            link: RuntimeLinkState::Reconnecting {
                attempt: 1,
                retry_in_ms: 2_000,
                max_attempts: None,
            },
        }),
    );
    assert!(text(&paint(&mut s, 120, 34)).contains("重连 1"));
    // Older transport without max_attempts still renders a single line.
    assert!(!text(&paint(&mut s, 120, 34)).contains("重连 1/"));
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionOpened {
            session: snapshot("running", Some(plan()), None),
        }),
    );
    let p = paint(&mut s, 120, 34);
    assert!(!text(&p).contains("与运行时的连接中断"), "{}", text(&p));
    assert!(text(&p).contains("计划 1/2"), "{}", text(&p));
}
