//! Headless `/bot-automations` page checks through the real reducer and
//! painted frame: list projection, rule enable/disable, manual trigger,
//! grant, delete confirmation, run history, run cancellation, failure details
//! and the typed create form. The page never owns state: every control emits
//! a typed `ManageBots` request.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use leveler_client_protocol::bot::{
    BotConfig, BotId, BotLifecycle, BotRequest, BotResponse, BotRuntimeState, BotView,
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

fn rule(id: &str, name: &str, trigger: BotAutomationTrigger, state: &str) -> BotAutomationView {
    let schedule = matches!(trigger, BotAutomationTrigger::Schedule { .. });
    BotAutomationView {
        id: BotAutomationId::new(id),
        bot_id: BotId::new("bot_alpha"),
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
        automation_name: "Waiting review".into(),
        task_id: Some(BotTaskId::new("btask_1")),
        session_id: Some(SessionId::new("sess-run")),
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
    let (action_query, request) = manage_request(&effects).expect("grant request");
    assert!(matches!(
        request,
        BotRequest::AutomationGrant {
            allow_external_side_effects: true,
            ..
        }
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
    let effects = press(&mut state, KeyCode::Enter);
    let (query_id, request) = manage_request(&effects).expect("create request");
    match request {
        BotRequest::AutomationCreate { create, .. } => {
            assert_eq!(create.name, name);
            assert_eq!(create.prompt, prompt);
            assert!(create.enabled);
            assert!(create.create_task);
            assert!(create.grant_unattended);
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

#[test]
fn bots_page_uppercase_a_opens_automations() {
    let mut state = fresh_state();
    state.bots.list = vec![BotView {
        id: BotId::new("bot_alpha"),
        name: "Alpha".into(),
        description: String::new(),
        lifecycle: BotLifecycle::Active,
        config: BotConfig {
            model: None,
            workspace: "/tmp/workspace-a".into(),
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
        created_at: "2026-12-26T00:00:00Z".into(),
        updated_at: "2026-12-26T00:00:00Z".into(),
        archived_at: None,
    }];
    state.active_screen = Screen::Bots;
    let effects = press(&mut state, KeyCode::Char('A'));
    let (_, request) = manage_request(&effects).expect("list request");
    assert!(matches!(request, BotRequest::AutomationList { .. }));
    assert_eq!(state.active_screen, Screen::BotAutomations);
    assert_eq!(state.bot_automations.bot_ref, "bot_alpha");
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
    let (_, req) = manage_request(&press(&mut state, KeyCode::Enter)).unwrap();
    let BotRequest::AutomationUpdate { update, .. } = req else {
        panic!()
    };
    assert_eq!(update.grant_unattended, Some(true));
    assert_eq!(update.allow_external_side_effects, Some(true));
    assert!(matches!(
        update.trigger,
        Some(BotAutomationTrigger::Schedule { .. })
    ));
}
