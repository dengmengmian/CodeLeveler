//! Headless `/bot-automations` page checks through the real reducer and
//! painted frame: list projection, rule enable/disable, manual trigger,
//! grant, delete confirmation, run history, run cancellation, failure details
//! and the typed create form. The page never owns state: every control emits
//! a typed `ManageBots` request.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use leveler_client_protocol::bot::{
    BotAttentionItem, BotAttentionKind, BotConfig, BotId, BotLifecycle, BotRequest, BotResponse,
    BotRuntimeState, BotView,
};
use leveler_client_protocol::bot_automation::{
    BotAutomationBudget, BotAutomationId, BotAutomationRunId, BotAutomationRunState,
    BotAutomationRunView, BotAutomationSource, BotAutomationTrigger, BotAutomationTriggerInput,
    BotAutomationView, BotEventKind, BotEventRule,
};
use leveler_client_protocol::bot_work::BotTaskId;
use leveler_client_protocol::schedule::ScheduleTriggerWire;
use leveler_client_protocol::{
    ClientCommand, CommandId, PermissionProfile, RuntimeEvent, SessionId,
};
use leveler_tui::action::{Action, Effect};
use leveler_tui::reducer::reduce;
use leveler_tui::render::render;
use leveler_tui::screen::Screen;
use leveler_tui::state::{AppState, Boot};
use leveler_tui::theme::Theme;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use unicode_width::UnicodeWidthStr;

fn fresh_state() -> AppState {
    AppState::new(
        Theme::no_color(),
        Boot {
            session_id: SessionId::new("bot-automation-page"),
            user: "u".into(),
            version: "0".into(),
            show_welcome: false,
            draft_path: None,
            history_path: None,
            context_window: 0,
            locale: leveler_tui::Locale::En,
            untrusted_config: Vec::new(),
            model_notice: None,
            thinking: None,
        },
    )
}

fn press(state: &mut AppState, code: KeyCode) -> Vec<Effect> {
    reduce(state, Action::Key(KeyEvent::new(code, KeyModifiers::NONE)))
}

fn type_text(state: &mut AppState, text: &str) {
    for ch in text.chars() {
        press(state, KeyCode::Char(ch));
    }
}

fn submit_slash(state: &mut AppState, command: &str) -> Vec<Effect> {
    state.composer.replace(command);
    press(state, KeyCode::Enter)
}

fn apply_response(state: &mut AppState, query_id: CommandId, response: BotResponse) -> Vec<Effect> {
    let requester_session_id = state.session_id.clone();
    reduce(
        state,
        Action::Runtime(RuntimeEvent::BotManaged {
            requester_session_id,
            query_id,
            response: Box::new(response),
        }),
    )
}

fn render_text(state: &mut AppState, width: u16, height: u16) -> String {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    terminal.draw(|frame| render(frame, state)).unwrap();
    let buffer = terminal.backend().buffer();
    let mut out = String::new();
    for y in 0..buffer.area.height {
        let mut x = 0;
        while x < buffer.area.width {
            let symbol = buffer.cell((x, y)).map(|cell| cell.symbol()).unwrap_or(" ");
            out.push_str(symbol);
            x += UnicodeWidthStr::width(symbol).max(1) as u16;
        }
        out.push('\n');
    }
    out
}

fn manage_request(effects: &[Effect]) -> Option<(CommandId, BotRequest)> {
    effects.iter().find_map(|effect| match effect {
        Effect::Send(ClientCommand::ManageBots {
            query_id, request, ..
        }) => Some((query_id.clone(), request.as_ref().clone())),
        _ => None,
    })
}

fn answer_scope(state: &mut AppState, effects: &[Effect]) -> Vec<Effect> {
    let (q, request) = manage_request(effects).expect("read Bot scope");
    assert!(matches!(request,BotRequest::Get{bot_ref} if bot_ref=="bot_alpha"));
    let mut bot = listed_bot();
    if state.bot_automations.bot_ref == "Updated guide" {
        bot.name = "Updated guide".into();
    }
    apply_response(state, q, BotResponse::Bot { bot: Box::new(bot) })
}

fn confirm_review(state: &mut AppState) -> Vec<Effect> {
    let effects = press(state, KeyCode::Char('y'));
    answer_scope(state, &effects)
}

fn rule(id: &str, name: &str, trigger: BotAutomationTrigger, state: &str) -> BotAutomationView {
    let schedule = matches!(trigger, BotAutomationTrigger::Schedule { .. });
    BotAutomationView {
        id: BotAutomationId::new(id),
        bot_id: BotId::new("bot_alpha"),
        target: leveler_client_protocol::bot::BotExecutionTarget::Project {
            path: "/tmp/workspace-a".into(),
        },
        name: name.into(),
        description: "Keeps the workspace healthy".into(),
        trigger_text: if schedule {
            "Every 3600s".into()
        } else {
            "on event: task_state_changed (task_state in waiting)".into()
        },
        trigger,
        prompt: "Review the waiting work and report it.".into(),
        task_title: name.into(),
        create_task: true,
        budget: BotAutomationBudget::default(),
        enabled: state != "disabled",
        state: state.into(),
        schedule_id: schedule.then(|| "sched_1".into()),
        grant_valid: schedule.then_some(state != "needs_grant"),
        revision: "a".repeat(64),
        failure_streak: if state == "backoff" { 1 } else { 0 },
        last_error: (state == "backoff").then(|| "provider failure".into()),
        last_run: None,
        next_run_at: schedule.then(|| "2026-12-27T09:00:00Z".into()),
        active_runs: 0,
        queued_runs: 0,
        created_by: "user:local".into(),
        created_at: "2026-12-26T00:00:00Z".into(),
        updated_at: "2026-12-26T00:00:00Z".into(),
        version: 1,
    }
}

fn run(
    id: &str,
    automation: &str,
    state: BotAutomationRunState,
    reason: Option<&str>,
) -> BotAutomationRunView {
    BotAutomationRunView {
        id: BotAutomationRunId::new(id),
        bot_id: BotId::new("bot_alpha"),
        automation_id: BotAutomationId::new(automation),
        target: leveler_client_protocol::bot::BotExecutionTarget::Project {
            path: "/tmp/workspace-a".into(),
        },
        automation_name: "Waiting review".into(),
        task_id: Some(BotTaskId::new("btask_1")),
        session_id: Some(SessionId::new("sess-run")),
        session_source: None,
        state,
        source: BotAutomationSource::Manual,
        trigger_detail: Some("manual".into()),
        attempt: 1,
        outcome: Some(if state == BotAutomationRunState::Completed {
            "completed".into()
        } else {
            "failed".into()
        }),
        stop: None,
        reason: reason.map(str::to_owned),
        error: (state == BotAutomationRunState::Failed).then(|| "provider returned 500".to_owned()),
        pending_count: 0,
        runtime_state: BotRuntimeState::Idle,
        cancel_requested: false,
        chain_depth: 0,
        budget: BotAutomationBudget::default(),
        usage: None,
        summary: Some("AUTOMATION_RESULT: summary ready".into()),
        created_at: "2026-12-26T00:00:00Z".into(),
        updated_at: "2026-12-26T00:00:01Z".into(),
        started_at: Some("2026-12-26T00:00:00Z".into()),
        finished_at: Some("2026-12-26T00:00:01Z".into()),
    }
}

fn open_page(state: &mut AppState) -> CommandId {
    let effects = submit_slash(state, "/bot-automations bot_alpha");
    assert_eq!(state.active_screen, Screen::BotAutomations);
    let (query_id, request) = manage_request(&effects).expect("list request");
    assert!(matches!(
        request,
        BotRequest::AutomationList { ref bot_ref } if bot_ref == "bot_alpha"
    ));
    query_id
}

#[test]
fn automation_page_lists_rules_and_runs_and_controls_them() {
    let mut state = fresh_state();
    let query_id = open_page(&mut state);
    let event_rule = BotAutomationTrigger::Event {
        rule: BotEventRule {
            kinds: vec![BotEventKind::TaskStateChanged],
            ..BotEventRule::default()
        },
    };
    let schedule_rule = BotAutomationTrigger::Schedule {
        trigger: ScheduleTriggerWire::Every {
            every_secs: 3600,
            anchor: None,
        },
    };
    let first = rule("bauto_1", "Waiting review", event_rule, "active");
    let second = rule("bauto_2", "Hourly report", schedule_rule, "needs_grant");
    apply_response(
        &mut state,
        query_id,
        BotResponse::Automations {
            automations: vec![first.clone(), second.clone()],
        },
    );
    let text = render_text(&mut state, 180, 40);
    assert!(text.contains("Waiting review"), "{text}");
    assert!(text.contains("Hourly report"), "{text}");
    assert!(text.contains("Needs grant"), "{text}");
    assert!(text.contains("Review the waiting work"), "{text}");
    assert!(text.contains("Task state changed"), "{text}");

    // Enter opens the selected rule's run history through the host query.
    let effects = press(&mut state, KeyCode::Enter);
    let (runs_query, request) = manage_request(&effects).expect("runs request");
    assert!(matches!(
        request,
        BotRequest::AutomationRuns {
            ref automation_id,
            ..
        } if automation_id.as_ref().map(|id| id.as_str()) == Some("bauto_1")
    ));
    apply_response(
        &mut state,
        runs_query,
        BotResponse::AutomationRuns {
            runs: vec![
                run("brun_live", "bauto_1", BotAutomationRunState::Running, None),
                run(
                    "brun_1",
                    "bauto_1",
                    BotAutomationRunState::Failed,
                    Some("run budget exceeded: max_duration_secs=1"),
                ),
                run("brun_2", "bauto_1", BotAutomationRunState::Completed, None),
            ],
        },
    );
    let text = render_text(&mut state, 180, 40);
    assert!(text.contains("brun_live"), "{text}");
    assert!(text.contains("brun_1"), "{text}");
    assert!(text.contains("Failed"), "{text}");

    // Cancel asks for confirmation, then emits the typed cancellation.
    press(&mut state, KeyCode::Char('c'));
    assert!(state.bot_automations.confirm_cancel_run);
    let effects = press(&mut state, KeyCode::Char('y'));
    let (action_query, request) = manage_request(&effects).expect("cancel request");
    assert!(matches!(
        request,
        BotRequest::AutomationCancelRun { ref run_id, .. } if run_id.as_str() == "brun_live"
    ));
    apply_response(
        &mut state,
        action_query,
        BotResponse::AutomationRun {
            run: Box::new(run(
                "brun_live",
                "bauto_1",
                BotAutomationRunState::Cancelled,
                Some("cancelled from TUI"),
            )),
        },
    );
    assert!(state.bot_automations.notice.is_some());

    // Selecting the failed run shows its failure reason, error and summary.
    press(&mut state, KeyCode::Down);
    let text = render_text(&mut state, 180, 40);
    assert!(text.contains("run budget exceeded"), "{text}");
    assert!(text.contains("provider returned 500"), "{text}");
    assert!(text.contains("AUTOMATION_RESULT: summary ready"), "{text}");

    // Esc returns to the rules list.
    press(&mut state, KeyCode::Esc);
    assert!(!state.bot_automations.show_runs);

    // e toggles the selected rule through the versioned host command.
    let effects = press(&mut state, KeyCode::Char('e'));
    let (action_query, request) = manage_request(&effects).expect("toggle request");
    assert!(matches!(
        request,
        BotRequest::AutomationSetEnabled {
            enabled: false,
            expected_version: 1,
            ..
        }
    ));
    let mut disabled = first.clone();
    disabled.enabled = false;
    disabled.state = "disabled".into();
    disabled.version = 2;
    apply_response(
        &mut state,
        action_query,
        BotResponse::Automation {
            automation: Box::new(disabled),
        },
    );
    assert_eq!(state.bot_automations.automations[0].state, "disabled");

    // Grant re-issues the unattended authorization for a schedule rule.
    press(&mut state, KeyCode::Down);
    let effects = press(&mut state, KeyCode::Char('g'));
    assert!(
        manage_request(&answer_scope(&mut state, &effects)).is_none(),
        "review the scope before granting"
    );
    let review = render_text(&mut state, 80, 24);
    assert!(
        review.contains("Hourly report")
            && review.contains("external")
            && review.contains("Alpha")
            && review.contains("Request approval"),
        "{review}"
    );
    assert!(manage_request(&press(&mut state, KeyCode::Enter)).is_none());
    assert!(manage_request(&press(&mut state, KeyCode::Esc)).is_none());
    let review = press(&mut state, KeyCode::Char('g'));
    answer_scope(&mut state, &review);
    let effects = confirm_review(&mut state);
    let (action_query, request) = manage_request(&effects).expect("grant request");
    assert!(matches!(
        request,
        BotRequest::AutomationUpdate { automation_id, expected_version: 1, update, .. }
          if automation_id == second.id && update.expected_bot_version==Some(1) && update.grant_unattended == Some(true)
            && update.allow_external_side_effects == Some(true) && update.enabled.is_none()
    ));
    let mut granted = second.clone();
    granted.grant_valid = Some(true);
    granted.state = "active".into();
    apply_response(
        &mut state,
        action_query,
        BotResponse::Automation {
            automation: Box::new(granted),
        },
    );
    assert_eq!(state.bot_automations.automations[1].state, "active");

    // t triggers the selected rule now; the response opens its run history.
    let effects = press(&mut state, KeyCode::Char('t'));
    let (action_query, request) = manage_request(&effects).expect("trigger request");
    assert!(matches!(
        request,
        BotRequest::AutomationTrigger {
            origin: BotAutomationTriggerInput::Manual,
            ..
        }
    ));
    apply_response(
        &mut state,
        action_query,
        BotResponse::AutomationRun {
            run: Box::new(run(
                "brun_3",
                "bauto_2",
                BotAutomationRunState::Running,
                None,
            )),
        },
    );
    assert!(state.bot_automations.show_runs);
    assert_eq!(
        state
            .bot_automations
            .runs_for
            .as_ref()
            .map(|id| id.as_str()),
        Some("bauto_2")
    );

    // Back to rules, delete is confirmed before the typed command.
    press(&mut state, KeyCode::Esc);
    press(&mut state, KeyCode::Char('d'));
    assert!(state.bot_automations.confirm_delete);
    let effects = press(&mut state, KeyCode::Char('y'));
    let (action_query, request) = manage_request(&effects).expect("delete request");
    assert!(matches!(
        request,
        BotRequest::AutomationDelete {
            expected_version: 1,
            ..
        }
    ));
    apply_response(
        &mut state,
        action_query,
        BotResponse::AutomationDeleted {
            automation_id: BotAutomationId::new("bauto_2"),
        },
    );
    assert_eq!(state.bot_automations.automations.len(), 1);
}

#[test]
fn automation_create_form_validates_trigger_and_grant_then_submits_typed_request() {
    let mut state = fresh_state();
    let _ = open_page(&mut state);
    press(&mut state, KeyCode::Char('n'));
    assert!(state.bot_automations.form.is_some());
    let name = "Nightly review";
    let prompt = "Review overnight changes.";
    type_text(&mut state, name);
    press(&mut state, KeyCode::Tab);
    type_text(&mut state, prompt);
    press(&mut state, KeyCode::Tab);
    // Replace the default trigger with a schedule that lacks a grant first.
    let field = &mut state.bot_automations.form.as_mut().unwrap().fields[2];
    field.value = "every:3600".into();
    press(&mut state, KeyCode::Tab);
    let effects = press(&mut state, KeyCode::Enter);
    assert!(
        manage_request(&effects).is_none(),
        "missing grant must not submit"
    );
    assert!(
        state
            .bot_automations
            .form
            .as_ref()
            .and_then(|form| form.error.as_deref())
            .unwrap_or("")
            .contains("grant"),
        "the form explains the missing unattended authorization"
    );
    state.bot_automations.form.as_mut().unwrap().fields[3].value = "yes".into();
    let review = press(&mut state, KeyCode::Enter);
    answer_scope(&mut state, &review);
    press(&mut state, KeyCode::Esc);
    let form = state.bot_automations.form.as_ref().expect("keep draft");
    assert_eq!(form.fields[0].value, name);
    assert_eq!(form.fields[1].value, prompt);
    assert_eq!(form.fields[3].value, "no");
    press(&mut state, KeyCode::Right);
    let review = press(&mut state, KeyCode::Enter);
    answer_scope(&mut state, &review);
    let effects = confirm_review(&mut state);
    let (query_id, request) = manage_request(&effects).expect("create request");
    match request {
        BotRequest::AutomationCreate { create, .. } => {
            assert_eq!(create.name, name);
            assert_eq!(create.prompt, prompt);
            assert!(create.enabled);
            assert!(create.create_task);
            assert_eq!(create.budget, BotAutomationBudget::default());
            assert!(create.grant_unattended);
            assert_eq!(create.expected_bot_version, Some(1));
            assert!(create.allow_external_side_effects);
            assert!(matches!(
                create.trigger,
                BotAutomationTrigger::Schedule {
                    trigger: ScheduleTriggerWire::Every {
                        every_secs: 3600,
                        ..
                    }
                }
            ));
        }
        other => panic!("expected AutomationCreate, got {other:?}"),
    }
    let created = rule(
        "bauto_new",
        name,
        BotAutomationTrigger::Schedule {
            trigger: ScheduleTriggerWire::Every {
                every_secs: 3600,
                anchor: None,
            },
        },
        "active",
    );
    apply_response(
        &mut state,
        query_id,
        BotResponse::Automation {
            automation: Box::new(created),
        },
    );
    assert!(
        state.bot_automations.form.is_none(),
        "form closes on success"
    );
    assert_eq!(state.bot_automations.automations.len(), 1);
    let text = render_text(&mut state, 180, 40);
    assert!(text.contains("Nightly review"), "{text}");
}

fn listed_bot() -> BotView {
    BotView {
        id: BotId::new("bot_alpha"),
        name: "Alpha".into(),
        description: String::new(),
        lifecycle: BotLifecycle::Active,
        config: BotConfig {
            model: None,
            default_workspace: Some("/tmp/workspace-a".into()),
            permission_mode: PermissionProfile::RequestApproval,
            allowed_tools: vec!["read".into()],
            allowed_skills: Vec::new(),
            allowed_mcp: Vec::new(),
            knowledge_read: vec!["*".into()],
            knowledge_write: Vec::new(),
        },
        config_version: 1,
        soul: "# Alpha SOUL\n".into(),
        soul_error: None,
        soul_version: 1,
        soul_sha256: "a".repeat(64),
        accessible_here: true,
        runtime_state: BotRuntimeState::Idle,
        sessions: Vec::new(),
        pending: Vec::new(),
        attention: None,
        created_at: "2026-12-26T00:00:00Z".into(),
        updated_at: "2026-12-26T00:00:00Z".into(),
        archived_at: None,
    }
}

#[test]
fn bots_page_uppercase_a_opens_automations() {
    let mut state = fresh_state();
    let mut other = listed_bot();
    other.id = BotId::new("bot_beta");
    other.name = "Beta".into();
    other.updated_at = "2026-12-27T00:00:00Z".into();
    let (query, _) = manage_request(&submit_slash(&mut state, "/bots")).unwrap();
    apply_response(
        &mut state,
        query,
        BotResponse::List {
            bots: vec![other, listed_bot()],
        },
    );
    press(&mut state, KeyCode::Down);
    assert_eq!(state.bots.selected, 1);
    let effects = press(&mut state, KeyCode::Char('A'));
    let (_, request) = manage_request(&effects).expect("list request");
    assert!(matches!(request, BotRequest::AutomationList { .. }));
    assert_eq!(state.active_screen, Screen::BotAutomations);
    assert_eq!(state.bot_automations.bot_ref, "bot_alpha");
    assert!(render_text(&mut state, 80, 24).contains("Bot: Alpha"));
    state.bots.list[0].name = "Alpha".into();
    assert!(render_text(&mut state, 80, 24).contains("Alpha · bot_alpha"));
    press(&mut state, KeyCode::Esc);
    assert_eq!(state.active_screen, Screen::Bots);
    assert_eq!(state.bots.selected, 1);
    press(&mut state, KeyCode::Esc);
    assert_eq!(state.active_screen, Screen::Conversation);
    submit_slash(&mut state, "/bot-automations");
    press(&mut state, KeyCode::Enter);
    assert_eq!(state.active_screen, Screen::BotAutomations);
    let selected = state.bots.selected;
    press(&mut state, KeyCode::Esc);
    assert_eq!(state.active_screen, Screen::Bots);
    assert_eq!(state.bots.selected, selected);
}

#[test]
fn run_history_localizes_worker_wait_and_budget_stop() {
    let mut state = fresh_state();
    open_page(&mut state);
    state.bot_automations.show_runs = true;
    let mut waiting = run("wait", "a", BotAutomationRunState::WaitingWorkers, None);
    waiting.outcome = None;
    let mut stopped = run("stop", "a", BotAutomationRunState::Failed, None);
    stopped.outcome = Some("budget_exhausted".into());
    stopped.stop = stopped.outcome.clone();
    state.bot_automations.runs = vec![waiting, stopped];
    for (locale, label, budget) in [
        (
            leveler_tui::Locale::En,
            "Waiting for Workers",
            "Budget exhausted",
        ),
        (leveler_tui::Locale::Zh, "等待 Worker", "预算耗尽"),
    ] {
        state.locale = locale;
        let text = render_text(&mut state, 180, 40);
        assert!(text.contains(label) && text.contains(budget), "{text}");
        assert!(
            !text.contains("waiting_workers") && !text.contains("budget_exhausted"),
            "{text}"
        );
    }
}

#[test]
fn edit_automation_retains_trigger_and_authority_uses_cas_and_updates_total_budget() {
    let mut state = fresh_state();
    let query = open_page(&mut state);
    let automation = rule(
        "bauto_1",
        "Review",
        BotAutomationTrigger::Schedule {
            trigger: ScheduleTriggerWire::Every {
                every_secs: 3600,
                anchor: None,
            },
        },
        "active",
    );
    let expected = automation.version;
    apply_response(
        &mut state,
        query,
        BotResponse::Automations {
            automations: vec![automation],
        },
    );
    press(&mut state, KeyCode::Char('m'));
    type_text(&mut state, " weekly");
    let form = state.bot_automations.form.as_mut().expect("edit dialog");
    form.fields
        .iter_mut()
        .find(|field| field.key == "requests")
        .unwrap()
        .value = "9".into();
    let effects = press(&mut state, KeyCode::Enter);
    let (_, request) = manage_request(&effects).expect("edit request");
    let BotRequest::AutomationUpdate {
        expected_version,
        update,
        ..
    } = request
    else {
        panic!()
    };
    assert_eq!(expected_version, expected);
    assert_eq!(update.name.as_deref(), Some("Review weekly"));
    assert_eq!(update.trigger, None);
    assert_eq!(update.grant_unattended, None);
    assert_eq!(update.allow_external_side_effects, None);
    assert_eq!(update.budget.unwrap().max_model_requests, 9);
}

#[test]
fn edit_schedule_uses_presets_validates_time_preserves_zone_and_pauses_without_regrant() {
    let mut state = fresh_state();
    let q = open_page(&mut state);
    let schedule = rule(
        "a",
        "Daily report",
        BotAutomationTrigger::Schedule {
            trigger: ScheduleTriggerWire::Daily {
                time: "07:00".into(),
                timezone: Some("Asia/Shanghai".into()),
            },
        },
        "active",
    );
    apply_response(
        &mut state,
        q,
        BotResponse::Automations {
            automations: vec![schedule],
        },
    );
    press(&mut state, KeyCode::Char('m'));
    press(&mut state, KeyCode::Tab);
    press(&mut state, KeyCode::Tab);
    assert!(render_text(&mut state, 115, 24).contains("daily:07:00"));
    for _ in 0..5 {
        press(&mut state, KeyCode::Backspace);
    }
    type_text(&mut state, "25:00");
    assert!(manage_request(&press(&mut state, KeyCode::Enter)).is_none());
    press(&mut state, KeyCode::Right);
    let (_, req) = manage_request(&press(&mut state, KeyCode::Enter)).unwrap();
    let BotRequest::AutomationUpdate {
        expected_version,
        update,
        ..
    } = req
    else {
        panic!()
    };
    assert_eq!(expected_version, 1);
    assert_eq!(update.enabled, Some(false));
    assert_eq!(update.grant_unattended, None);
    assert_eq!(update.allow_external_side_effects, None);
    assert!(
        matches!(update.trigger,Some(BotAutomationTrigger::Schedule{trigger:ScheduleTriggerWire::Weekly{timezone:Some(tz),..}}) if tz=="Asia/Shanghai")
    );
}

#[test]
fn convert_event_to_schedule_requires_explicit_grant() {
    let mut state = fresh_state();
    let q = open_page(&mut state);
    let event = rule(
        "a",
        "Review",
        BotAutomationTrigger::Event {
            rule: BotEventRule {
                kinds: vec![BotEventKind::WorkerTerminal],
                ..Default::default()
            },
        },
        "active",
    );
    apply_response(
        &mut state,
        q,
        BotResponse::Automations {
            automations: vec![event],
        },
    );
    press(&mut state, KeyCode::Char('m'));
    press(&mut state, KeyCode::Tab);
    press(&mut state, KeyCode::Tab);
    press(&mut state, KeyCode::Right);
    assert!(manage_request(&press(&mut state, KeyCode::Enter)).is_none());
    press(&mut state, KeyCode::Tab);
    press(&mut state, KeyCode::Right);
    let review = press(&mut state, KeyCode::Enter);
    answer_scope(&mut state, &review);
    let (_, req) = manage_request(&confirm_review(&mut state)).unwrap();
    let BotRequest::AutomationUpdate { update, .. } = req else {
        panic!()
    };
    assert_eq!(update.grant_unattended, Some(true));
    assert_eq!(update.expected_bot_version, Some(1));
    assert_eq!(update.allow_external_side_effects, Some(true));
    assert!(matches!(
        update.trigger,
        Some(BotAutomationTrigger::Schedule { .. })
    ));
}

fn scheduled_rule(id: &str) -> BotAutomationView {
    rule(
        id,
        "Hourly report",
        BotAutomationTrigger::Schedule {
            trigger: ScheduleTriggerWire::Every {
                every_secs: 3600,
                anchor: None,
            },
        },
        "active",
    )
}

#[test]
fn narrow_rule_and_grant_put_the_owner_and_scope_before_technical_ids() {
    for locale in [leveler_tui::Locale::Zh, leveler_tui::Locale::En] {
        let mut state = fresh_state();
        state.locale = locale;
        let effects = submit_slash(&mut state, "/bot-automations Updated guide");
        let (q, _) = manage_request(&effects).unwrap();
        let mut item = scheduled_rule("bauto_27d01b1e-fd99-438b-b83d-bfcbadd171b8");
        item.schedule_id = Some("a5319068-e8eb-4643-885c-c4706e2f3e4c".into());
        item.prompt = "Check release".into();
        apply_response(
            &mut state,
            q,
            BotResponse::Automations {
                automations: vec![item],
            },
        );
        for grant in [false, true] {
            if grant {
                let review = press(&mut state, KeyCode::Char('g'));
                answer_scope(&mut state, &review);
            }
            let frame = render_text(&mut state, 80, 24);
            assert!(
                frame.contains("Updated guide")
                    && frame.contains("Hourly report")
                    && frame.contains("1500000"),
                "{frame}"
            );
            if grant {
                assert!(frame.contains("read"), "{frame}");
            }
            let prompt = frame
                .find("Check release")
                .expect("the instruction fits on the first page");
            assert!(
                !frame[..prompt].contains("bauto_") && !frame[..prompt].contains("a5319068"),
                "{frame}"
            );
            for _ in 0..10 {
                press(&mut state, KeyCode::PageDown);
            }
            let end = render_text(&mut state, 80, 24);
            assert!(
                end.contains("bauto_27d01b1e") && end.contains("a5319068"),
                "{end}"
            );
        }
    }
}

#[test]
fn late_refresh_cannot_move_a_confirmation_to_another_rule_or_run() {
    for key in ['d', 'g', 'c'] {
        let mut state = fresh_state();
        let q = open_page(&mut state);
        apply_response(
            &mut state,
            q,
            BotResponse::Automations {
                automations: vec![scheduled_rule("original")],
            },
        );
        if key == 'c' {
            let (q, _) = manage_request(&press(&mut state, KeyCode::Enter)).unwrap();
            apply_response(
                &mut state,
                q,
                BotResponse::AutomationRuns {
                    runs: vec![run(
                        "running",
                        "original",
                        BotAutomationRunState::Running,
                        None,
                    )],
                },
            );
        }
        let (late, _) = manage_request(&press(&mut state, KeyCode::Char('r'))).unwrap();
        let effects = press(&mut state, KeyCode::Char(key));
        if key == 'g' {
            answer_scope(&mut state, &effects);
        } else {
            assert!(manage_request(&effects).is_none());
        }
        let refresh = if key == 'c' {
            BotResponse::AutomationRuns {
                runs: vec![run("new", "original", BotAutomationRunState::Running, None)],
            }
        } else {
            BotResponse::Automations {
                automations: vec![scheduled_rule("new")],
            }
        };
        apply_response(&mut state, late, refresh);
        assert!(manage_request(&reduce(&mut state, Action::Paste("y\n".into()))).is_none());
        assert!(manage_request(&press(&mut state, KeyCode::Enter)).is_none());
        let effects = if key == 'g' {
            confirm_review(&mut state)
        } else {
            press(&mut state, KeyCode::Char('y'))
        };
        let (_, command) = manage_request(&effects).unwrap();
        match command {
            BotRequest::AutomationDelete {
                automation_id,
                expected_version: 1,
                ..
            }
            | BotRequest::AutomationUpdate {
                automation_id,
                expected_version: 1,
                ..
            } => assert_eq!(automation_id.as_str(), "original"),
            BotRequest::AutomationCancelRun { run_id, .. } => {
                assert_eq!(run_id.as_str(), "running")
            }
            other => panic!("unexpected confirmation: {other:?}"),
        }
    }
}

#[test]
fn narrow_automation_view_keeps_focus_and_error_visible_in_both_locales() {
    for locale in [leveler_tui::Locale::Zh, leveler_tui::Locale::En] {
        let mut state = fresh_state();
        state.locale = locale;
        let q = open_page(&mut state);
        apply_response(
            &mut state,
            q,
            BotResponse::Automations {
                automations: vec![],
            },
        );
        let empty = render_text(&mut state, 80, 24);
        assert!(
            empty.contains(if locale == leveler_tui::Locale::Zh {
                "n 新建"
            } else {
                "n to create"
            }),
            "{empty}"
        );
        press(&mut state, KeyCode::Char('n'));
        let form = state.bot_automations.form.as_mut().unwrap();
        assert_eq!(form.fields[3].value, "no");
        form.fields[1].value = "review ".repeat(180);
        press(&mut state, KeyCode::Up);
        let narrow = render_text(&mut state, 62, 16);
        assert!(narrow.contains("900▌"), "{narrow}");
        press(&mut state, KeyCode::Enter);
        let error = render_text(&mut state, 62, 16);
        assert!(
            error.contains(if locale == leveler_tui::Locale::Zh {
                "名称不能为空"
            } else {
                "Name is required"
            }),
            "{error}"
        );
    }
}

#[test]
fn automation_paste_changes_only_the_focused_text_without_granting() {
    let mut state = fresh_state();
    open_page(&mut state);
    press(&mut state, KeyCode::Char('n'));
    type_text(&mut state, "Report");
    press(&mut state, KeyCode::Tab);
    let prompt = "检查项目\n只作报告";
    assert!(manage_request(&reduce(&mut state, Action::Paste(prompt.into()))).is_none());
    press(&mut state, KeyCode::Tab);
    press(&mut state, KeyCode::Right);
    press(&mut state, KeyCode::Tab);
    assert!(manage_request(&reduce(&mut state, Action::Paste("yes\n".into()))).is_none());
    let form = state.bot_automations.form.as_ref().unwrap();
    assert_eq!(form.fields[0].value, "Report");
    assert_eq!(form.fields[1].value, prompt);
    assert_eq!(form.fields[3].value, "no");
    assert!(manage_request(&press(&mut state, KeyCode::Enter)).is_none());
}

#[test]
fn no_argument_uses_current_bot_or_asks_for_one() {
    let mut state = fresh_state();
    let effects = submit_slash(&mut state, "/bot-automations");
    assert_eq!(state.active_screen, Screen::Bots);
    assert!(matches!(
        manage_request(&effects),
        Some((_, BotRequest::List))
    ));
    let mut state = fresh_state();
    state.session_identity = Some(leveler_client_protocol::UiSessionIdentity {
        kind: "bot".into(),
        id: "bot_beta".into(),
        name: "Beta".into(),
        worker_id: None,
        worker_title: None,
    });
    let effects = submit_slash(&mut state, "/bot-automations");
    assert!(
        matches!(manage_request(&effects), Some((_,BotRequest::AutomationList {bot_ref})) if bot_ref == "bot_beta")
    );
    press(&mut state, KeyCode::Esc);
    assert_eq!(state.active_screen, Screen::Conversation);
}

fn open_two_rules() -> AppState {
    let mut state = fresh_state();
    let query = open_page(&mut state);
    apply_response(
        &mut state,
        query,
        BotResponse::Automations {
            automations: vec![scheduled_rule("first"), scheduled_rule("second")],
        },
    );
    state
}

#[test]
fn cancel_ack_after_leaving_history_does_not_reopen_it() {
    let mut state = open_two_rules();
    let (q, _) = manage_request(&press(&mut state, KeyCode::Enter)).unwrap();
    apply_response(
        &mut state,
        q,
        BotResponse::AutomationRuns {
            runs: vec![run("live", "first", BotAutomationRunState::Running, None)],
        },
    );
    press(&mut state, KeyCode::Char('c'));
    let (q, _) = manage_request(&press(&mut state, KeyCode::Char('y'))).unwrap();
    press(&mut state, KeyCode::Esc);
    press(&mut state, KeyCode::Down);
    apply_response(
        &mut state,
        q,
        BotResponse::AutomationRun {
            run: Box::new(run("live", "first", BotAutomationRunState::Cancelled, None)),
        },
    );
    assert_eq!(state.bot_automations.selected, 1);
    assert!(!state.bot_automations.show_runs);
    assert!(state.bot_automations.runs_for.is_none());
    assert!(state.bot_automations.action_query.is_none());
}

#[test]
fn trigger_ack_only_opens_history_while_the_original_selection_is_untouched() {
    for navigation in [
        vec![KeyCode::Down],
        vec![KeyCode::Down, KeyCode::Up],
        vec![KeyCode::Enter, KeyCode::Esc],
        vec![KeyCode::Esc],
    ] {
        let mut state = open_two_rules();
        let (q, _) = manage_request(&press(&mut state, KeyCode::Char('t'))).unwrap();
        for key in navigation {
            press(&mut state, key);
        }
        let screen = state.active_screen;
        apply_response(
            &mut state,
            q,
            BotResponse::AutomationRun {
                run: Box::new(run("live", "first", BotAutomationRunState::Running, None)),
            },
        );
        assert_eq!(state.active_screen, screen);
        assert!(!state.bot_automations.show_runs);
        assert!(state.bot_automations.action_query.is_none());
    }
}

#[test]
fn long_history_keeps_selected_run_on_refresh_and_scrolls_summary() {
    let mut state = fresh_state();
    let q = open_page(&mut state);
    apply_response(
        &mut state,
        q,
        BotResponse::Automations {
            automations: vec![scheduled_rule("hourly")],
        },
    );
    let (q, _) = manage_request(&press(&mut state, KeyCode::Enter)).unwrap();
    let mut previous = run("previous", "hourly", BotAutomationRunState::Completed, None);
    previous.summary = Some("completed\n".repeat(15) + "LAST LINE");
    apply_response(
        &mut state,
        q,
        BotResponse::AutomationRuns {
            runs: vec![previous.clone()],
        },
    );
    let (q, _) = manage_request(&press(&mut state, KeyCode::Char('r'))).unwrap();
    apply_response(
        &mut state,
        q,
        BotResponse::AutomationRuns {
            runs: vec![
                run("new", "hourly", BotAutomationRunState::Running, None),
                previous,
            ],
        },
    );
    assert_eq!(state.bot_automations.run_selected, 1);
    for _ in 0..15 {
        press(&mut state, KeyCode::PageDown);
    }
    let text = render_text(&mut state, 80, 24);
    assert!(text.contains("LAST LINE"), "{text}");
}

#[test]
fn inbox_rechecks_the_exact_rule_and_never_grants_on_navigation() {
    for missing in [false, true] {
        let mut state = fresh_state();
        let mut bot = listed_bot();
        bot.attention = Some(vec![BotAttentionItem {
            key: "grant:target:r1".into(),
            kind: BotAttentionKind::Grant,
            summary: "Review grant".into(),
            created_at: bot.updated_at.clone(),
            task_id: None,
            worker_id: None,
            task_title: None,
            worker_title: None,
            group_id: None,
            member_id: None,
            session_id: None,
            workspace: None,
            workspace_kind: None,
            source_id: None,
            conversation_id: None,
            automation_id: Some("target".into()),
        }]);
        let (q, _) = manage_request(&submit_slash(&mut state, "/bots")).unwrap();
        apply_response(&mut state, q, BotResponse::List { bots: vec![bot] });
        press(&mut state, KeyCode::Char('I'));
        let (q, request) = manage_request(&press(&mut state, KeyCode::Enter)).unwrap();
        assert!(matches!(request,BotRequest::AutomationList{bot_ref} if bot_ref=="bot_alpha"));
        let mut target = scheduled_rule("target");
        target.grant_valid = Some(false);
        target.version = 7;
        let mut rules = vec![scheduled_rule("other")];
        if !missing {
            rules.push(target);
        }
        let results = apply_response(
            &mut state,
            q,
            BotResponse::Automations { automations: rules },
        );
        assert_eq!(state.bot_automations.form.is_some(), !missing);
        let result = if missing {
            assert!(manage_request(&results).is_none());
            manage_request(&press(&mut state, KeyCode::Char('y')))
        } else {
            assert!(manage_request(&answer_scope(&mut state, &results)).is_none());
            manage_request(&confirm_review(&mut state))
        };
        if missing {
            assert!(result.is_none())
        } else {
            assert!(
                matches!(result,Some((_,BotRequest::AutomationUpdate{automation_id,expected_version:7,..})) if automation_id.as_str()=="target")
            );
        }
    }
}

#[test]
fn grant_confirmation_is_discarded_on_disconnect_and_projection_change() {
    for disconnect in [false, true] {
        let mut state = fresh_state();
        let query = open_page(&mut state);
        apply_response(
            &mut state,
            query,
            BotResponse::Automations {
                automations: vec![scheduled_rule("target")],
            },
        );
        let effects = press(&mut state, KeyCode::Char('g'));
        answer_scope(&mut state, &effects);
        assert!(state.bot_automations.form.is_some());
        if disconnect {
            state.runtime_connected = false;
        } else {
            let session_id = state.session_id.clone();
            reduce(
                &mut state,
                Action::Runtime(RuntimeEvent::BotProjectionChanged { session_id }),
            );
        }
        let effects = press(&mut state, KeyCode::Char('y'));
        assert!(!matches!(
            manage_request(&effects),
            Some((_, BotRequest::AutomationUpdate { .. }))
        ));
        assert!(state.bot_automations.form.is_none());
    }
}

#[test]
fn grant_review_requires_scope_and_rechecks_config_before_authorizing() {
    let mut state = fresh_state();
    let query = open_page(&mut state);
    apply_response(
        &mut state,
        query,
        BotResponse::Automations {
            automations: vec![scheduled_rule("target")],
        },
    );
    let (q, req) = manage_request(&press(&mut state, KeyCode::Char('g'))).expect("read scope");
    assert!(matches!(req,BotRequest::Get{bot_ref} if bot_ref=="bot_alpha"));
    apply_response(
        &mut state,
        q,
        BotResponse::Bot {
            bot: Box::new(listed_bot()),
        },
    );
    let text = render_text(&mut state, 100, 30);
    assert!(
        text.contains("Request approval") && text.contains("read") && text.contains("workspace-a"),
        "{text}"
    );
    let (q, req) = manage_request(&press(&mut state, KeyCode::Char('y'))).unwrap();
    assert!(matches!(req, BotRequest::Get { .. }));
    let mut current = listed_bot();
    current.config_version += 1;
    current.config.permission_mode = PermissionProfile::FullAccess;
    let effects = apply_response(
        &mut state,
        q,
        BotResponse::Bot {
            bot: Box::new(current),
        },
    );
    assert!(!matches!(
        manage_request(&effects),
        Some((_, BotRequest::AutomationUpdate { .. }))
    ));
    assert!(state.bot_automations.form.is_none());
    assert!(!matches!(
        manage_request(&press(&mut state, KeyCode::Char('y'))),
        Some((_, BotRequest::AutomationUpdate { .. }))
    ));
}

#[test]
fn a_write_conflict_preserves_the_draft_but_requires_a_fresh_grant() {
    let mut state = fresh_state();
    open_page(&mut state);
    press(&mut state, KeyCode::Char('n'));
    type_text(&mut state, "My schedule");
    press(&mut state, KeyCode::Tab);
    type_text(&mut state, "Review tests");
    press(&mut state, KeyCode::Tab);
    press(&mut state, KeyCode::Right);
    press(&mut state, KeyCode::Tab);
    press(&mut state, KeyCode::Right);
    let review = press(&mut state, KeyCode::Enter);
    answer_scope(&mut state, &review);
    let (query, request) = manage_request(&confirm_review(&mut state)).unwrap();
    assert!(
        matches!(request, BotRequest::AutomationCreate { create, .. } if create.expected_bot_version == Some(1))
    );
    apply_response(
        &mut state,
        query,
        BotResponse::Error {
            code: "conflict".into(),
            message: "Bot configuration changed".into(),
            current_version: Some(2),
            candidates: vec![],
        },
    );
    let form = state.bot_automations.form.as_ref().expect("draft remains");
    assert!(!form.submitting);
    assert_eq!(form.fields[0].value, "My schedule");
    assert_eq!(form.fields[1].value, "Review tests");
    assert_eq!(form.fields[3].value, "no");
    let text = render_text(&mut state, 80, 24);
    assert!(
        text.contains("Review again") && text.contains("v2"),
        "{text}"
    );
    assert!(manage_request(&press(&mut state, KeyCode::Enter)).is_none());
}
