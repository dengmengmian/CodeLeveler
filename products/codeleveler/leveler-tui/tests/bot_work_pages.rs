//! Headless `/bot-tasks` and `/bot-workers` page checks through the real
//! reducer and painted frame: list projection, task start/cancel/reopen,
//! Worker cancel/continue/takeover, opening the Worker's Runtime session and
//! the rendered detail (workspace, session, result, pending).

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use leveler_client_protocol::bot::{BotId, BotRequest, BotResponse, BotRuntimeState};
use leveler_client_protocol::bot_work::{
    BotTaskAcceptance, BotTaskCheck, BotTaskId, BotTaskState, BotTaskView, BotWorkerId,
    BotWorkerResultView, BotWorkerState, BotWorkerView, BotWorkerWorkspaceKind,
    BotWorkerWorkspaceView,
};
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
            session_id: SessionId::new("bot-work-page"),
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

fn task(id: &str, state: BotTaskState, version: u64) -> BotTaskView {
    BotTaskView {
        id: BotTaskId::new(id),
        bot_id: BotId::new("bot_alpha"),
        title: "Ship verified report".into(),
        description: "Write report.md and verify it".into(),
        acceptance: vec![BotTaskAcceptance {
            id: "file-1".into(),
            description: "report.md exists".into(),
            check: Some(BotTaskCheck::DeliverableFile {
                worker_id: Some(BotWorkerId::new("bworker_1")),
                path: "report.md".into(),
                min_bytes: 8,
            }),
        }],
        state,
        version,
        cancel_requested: false,
        reason: None,
        created_by: "user:local".into(),
        created_at: "2026-12-26T00:00:00Z".into(),
        updated_at: "2026-12-26T00:01:00Z".into(),
        started_at: Some("2026-12-26T00:00:10Z".into()),
        completed_at: None,
        workspace: None,
        workspace_kind: leveler_client_protocol::bot::BotWorkspaceKind::Projectless,
        execution_session_source: None,
        completion: None,
        workers: Vec::new(),
        pending: Vec::new(),
        execution_session_id: None,
        origin_run_id: None,
        origin_automation_id: None,
        completion_blockers: None,
        group_budget: None,
        group_budget_usage: None,
    }
}

fn worker(state: BotWorkerState, controlled: &str) -> BotWorkerView {
    BotWorkerView {
        task_target: Some(leveler_client_protocol::bot::BotExecutionTarget::Projectless),
        usage: None,
        attributed_usage: None,
        id: BotWorkerId::new("bworker_1"),
        bot_id: BotId::new("bot_alpha"),
        task_id: BotTaskId::new("btask_1"),
        title: "Write the report".into(),
        brief: "Write report.md in the workspace.".into(),
        state,
        version: 4,
        attempt: 2,
        session_id: Some(SessionId::new("worker-session-1")),
        model: Some(leveler_model::ModelRef::parse("mock/m").unwrap()),
        permission_mode: PermissionProfile::RequestApproval,
        read_only: false,
        timeout_secs: None,
        workspace: BotWorkerWorkspaceView {
            kind: BotWorkerWorkspaceKind::Worktree,
            path: "/tmp/worktrees/bworker_1".into(),
            branch: Some("leveler/worker-bworker_1".into()),
            base_ref: Some("HEAD".into()),
            base_commit: Some("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into()),
            repo_root: Some("/tmp/repo".into()),
            state: "ready".into(),
            released_at: None,
        },
        cancel_requested: false,
        cancel_reason: None,
        controlled_by: controlled.into(),
        taken_over_at: None,
        dismissed: false,
        dismissed_reason: None,
        pending_count: 0,
        runtime_state: BotRuntimeState::Running,
        result: Some(Box::new(BotWorkerResultView {
            delivery_sha256: Default::default(),
            worker_id: BotWorkerId::new("bworker_1"),
            task_id: BotTaskId::new("btask_1"),
            attempt: 2,
            attempt_id: "bworker_1-a2".into(),
            session_id: Some(SessionId::new("worker-session-1")),
            state: BotWorkerState::Completed,
            outcome: "completed".into(),
            stop: Some("completed".into()),
            reason: None,
            warnings: Vec::new(),
            summary: Some("report.md written and checked".into()),
            error: None,
            verification: None,
            workspace_kind: Some(BotWorkerWorkspaceKind::Worktree),
            workspace_path: Some("/tmp/worktrees/bworker_1".into()),
            branch: Some("leveler/worker-bworker_1".into()),
            base_commit: Some("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into()),
            head_commit: Some("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".into()),
            workspace_dirty: Some(true),
            modified_files: vec!["report.md".into()],
            commits: Vec::new(),
            workspace_error: None,
            finished_at: Some("2026-12-26T00:02:00Z".into()),
        })),
        created_by: "bot:bot_alpha".into(),
        created_at: "2026-12-26T00:00:20Z".into(),
        updated_at: "2026-12-26T00:01:30Z".into(),
        started_at: Some("2026-12-26T00:00:25Z".into()),
        finished_at: None,
        task_version: None,
    }
}

#[test]
fn bot_tasks_page_lists_starts_cancels_reopens_and_jumps_to_workers() {
    let mut state = fresh_state();
    let effects = submit_slash(&mut state, "/bot-tasks bot_alpha");
    let (query, request) = manage_request(&effects).expect("task list query");
    assert!(
        matches!(request, BotRequest::TaskList { ref bot_ref, include_closed: true } if bot_ref == "bot_alpha")
    );
    assert_eq!(state.active_screen, Screen::BotTasks);
    apply_response(
        &mut state,
        query,
        BotResponse::Tasks {
            tasks: vec![
                task("btask_a", BotTaskState::Planned, 2),
                task("btask_b", BotTaskState::Done, 5),
            ],
        },
    );
    assert_eq!(state.bot_tasks.tasks.len(), 2);
    let text = render_text(&mut state, 110, 30);
    assert!(text.contains("Bot Tasks"), "{text}");
    assert!(text.contains("Ship verified report"), "{text}");
    assert!(text.contains("Write report.md and verify it"), "{text}");
    assert!(text.contains("report.md exists"), "{text}");

    // `s` starts the Planned task with its observed CAS version.
    let effects = press(&mut state, KeyCode::Char('s'));
    let (query, request) = manage_request(&effects).expect("task start");
    match &request {
        BotRequest::TaskStart {
            task_id,
            expected_version,
            ..
        } => {
            assert_eq!(task_id.as_str(), "btask_a");
            assert_eq!(*expected_version, 2);
        }
        other => panic!("unexpected request: {other:?}"),
    }
    apply_response(
        &mut state,
        query,
        BotResponse::Task {
            task: Box::new(task("btask_a", BotTaskState::Working, 3)),
        },
    );
    assert_eq!(state.bot_tasks.tasks[0].state, BotTaskState::Working);

    // `c` asks for confirmation, then sends TaskCancel with the current version.
    let effects = press(&mut state, KeyCode::Char('c'));
    assert!(effects.is_empty());
    assert!(state.bot_tasks.confirm_cancel);
    assert!(render_text(&mut state, 110, 30).contains("Cancel this task?"));
    let effects = press(&mut state, KeyCode::Char('n'));
    assert!(effects.is_empty());
    assert!(!state.bot_tasks.confirm_cancel);
    press(&mut state, KeyCode::Char('c'));
    let effects = press(&mut state, KeyCode::Char('y'));
    let (query, request) = manage_request(&effects).expect("task cancel");
    match &request {
        BotRequest::TaskCancel {
            task_id,
            expected_version,
            ..
        } => {
            assert_eq!(task_id.as_str(), "btask_a");
            assert_eq!(*expected_version, 3);
        }
        other => panic!("unexpected request: {other:?}"),
    }
    apply_response(
        &mut state,
        query,
        BotResponse::Task {
            task: Box::new(task("btask_a", BotTaskState::Cancelled, 4)),
        },
    );

    // `u` reopens a Done task.
    press(&mut state, KeyCode::Down);
    assert_eq!(state.bot_tasks.selected, 1);
    let effects = press(&mut state, KeyCode::Char('u'));
    let (query, request) = manage_request(&effects).expect("task reopen");
    match &request {
        BotRequest::TaskReopen {
            expected_version, ..
        } => assert_eq!(*expected_version, 5),
        other => panic!("unexpected request: {other:?}"),
    }
    apply_response(
        &mut state,
        query,
        BotResponse::Task {
            task: Box::new(task("btask_b", BotTaskState::Planned, 6)),
        },
    );
    // `w` switches to the Worker page for the same Bot.
    let effects = press(&mut state, KeyCode::Char('w'));
    let (_query, request) = manage_request(&effects).expect("workers list");
    assert!(matches!(request, BotRequest::WorkerList { .. }));
    assert_eq!(state.active_screen, Screen::BotWorkers);
    assert_eq!(state.bot_workers.bot_ref, "bot_alpha");
}

#[test]
fn bot_workers_page_shows_workspace_result_and_controls_worker() {
    let mut state = fresh_state();
    let effects = submit_slash(&mut state, "/bot-workers bot_alpha");
    let (query, request) = manage_request(&effects).expect("worker list query");
    assert!(
        matches!(request, BotRequest::WorkerList { ref bot_ref, .. } if bot_ref == "bot_alpha")
    );
    assert_eq!(state.active_screen, Screen::BotWorkers);
    apply_response(
        &mut state,
        query,
        BotResponse::Workers {
            workers: vec![worker(BotWorkerState::Running, "bot")],
        },
    );
    let text = render_text(&mut state, 118, 34);
    assert!(text.contains("Bot Workers"), "{text}");
    assert!(text.contains("Write the report"), "{text}");
    assert!(text.contains("worker-session-1"), "{text}");
    assert!(text.contains("worktree"), "{text}");
    assert!(text.contains("/tmp/worktrees/bworker_1"), "{text}");
    assert!(text.contains("leveler/worker-bworker_1"), "{text}");
    assert!(text.contains("report.md written and checked"), "{text}");
    assert!(text.contains("modified: report.md"), "{text}");

    // Cancel requires confirmation and sends WorkerCancel with a fresh request id.
    press(&mut state, KeyCode::Char('c'));
    assert!(state.bot_workers.confirm_cancel);
    assert!(render_text(&mut state, 110, 30).contains("Cancel this Worker?"));
    let effects = press(&mut state, KeyCode::Char('y'));
    let (query, request) = manage_request(&effects).expect("worker cancel");
    match &request {
        BotRequest::WorkerCancel {
            worker_id,
            request_id,
            ..
        } => {
            assert_eq!(worker_id.as_str(), "bworker_1");
            assert!(request_id.is_some());
        }
        other => panic!("unexpected request: {other:?}"),
    }
    apply_response(
        &mut state,
        query,
        BotResponse::Worker {
            worker: Box::new(worker(BotWorkerState::Cancelled, "bot")),
        },
    );

    // Continue opens a text prompt, then sends WorkerContinue with content.
    let effects = press(&mut state, KeyCode::Char('m'));
    assert!(effects.is_empty());
    assert!(state.bot_workers.continue_prompt.is_some());
    type_text(&mut state, "add tests");
    let prompt = render_text(&mut state, 100, 24);
    assert!(prompt.contains("Continue Worker"), "{prompt}");
    assert!(prompt.contains("add tests"), "{prompt}");
    let effects = press(&mut state, KeyCode::Enter);
    let (query, request) = manage_request(&effects).expect("worker continue");
    match &request {
        BotRequest::WorkerContinue {
            worker_id,
            request_id,
            content,
            ..
        } => {
            assert_eq!(worker_id.as_str(), "bworker_1");
            assert!(request_id.is_some());
            assert_eq!(content, "add tests");
        }
        other => panic!("unexpected request: {other:?}"),
    }
    apply_response(
        &mut state,
        query,
        BotResponse::Worker {
            worker: Box::new(worker(BotWorkerState::Running, "bot")),
        },
    );

    // Takeover sends WorkerTakeover (not release) while the Bot controls it.
    let effects = press(&mut state, KeyCode::Char('t'));
    let (query, request) = manage_request(&effects).expect("worker takeover");
    match &request {
        BotRequest::WorkerTakeover {
            worker_id, release, ..
        } => {
            assert_eq!(worker_id.as_str(), "bworker_1");
            assert!(!release);
        }
        other => panic!("unexpected request: {other:?}"),
    }
    apply_response(
        &mut state,
        query,
        BotResponse::Worker {
            worker: Box::new(worker(BotWorkerState::Running, "user:local")),
        },
    );
    assert!(render_text(&mut state, 100, 24).contains("user:local"));
    let effects = press(&mut state, KeyCode::Char('t'));
    let (query, request) = manage_request(&effects).expect("worker release");
    match &request {
        BotRequest::WorkerTakeover { release, .. } => assert!(*release),
        other => panic!("unexpected request: {other:?}"),
    }
    apply_response(
        &mut state,
        query,
        BotResponse::Worker {
            worker: Box::new(worker(BotWorkerState::Completed, "bot")),
        },
    );

    // Enter opens the Worker's real Runtime session and returns to chat.
    let effects = press(&mut state, KeyCode::Enter);
    let opened = effects.iter().find_map(|effect| match effect {
        Effect::Send(ClientCommand::OpenSessionFor { session_id, .. }) => Some(session_id.clone()),
        _ => None,
    });
    assert_eq!(opened, Some(SessionId::new("worker-session-1")));
    assert_eq!(state.active_screen, Screen::Conversation);

    // A narrow terminal still paints the page without panicking.
    let mut narrow = fresh_state();
    let effects = submit_slash(&mut narrow, "/bot-workers bot_alpha");
    let (query, _) = manage_request(&effects).unwrap();
    apply_response(
        &mut narrow,
        query,
        BotResponse::Workers {
            workers: vec![worker(BotWorkerState::Running, "bot")],
        },
    );
    let text = render_text(&mut narrow, 32, 14);
    assert!(text.contains("Bot Workers"), "{text}");
}

#[test]
fn no_argument_work_commands_pick_a_bot_without_opening_a_session() {
    for cmd in ["/bot-workers", "/bot-tasks"] {
        let mut state = fresh_state();
        let effects = submit_slash(&mut state, cmd);
        assert_eq!(state.active_screen, Screen::Bots);
        assert!(matches!(
            manage_request(&effects),
            Some((_, BotRequest::List))
        ));
        assert_eq!(state.session_id, SessionId::new("bot-work-page"));
    }
}

#[test]
fn task_worker_drilldown_retains_scope_and_returns_to_the_selected_task() {
    let mut state = fresh_state();
    let (q, _) = manage_request(&submit_slash(&mut state, "/bot-tasks bot_alpha")).unwrap();
    apply_response(
        &mut state,
        q,
        BotResponse::Tasks {
            tasks: vec![
                task("other", BotTaskState::Working, 4),
                task("btask_1", BotTaskState::Working, 3),
            ],
        },
    );
    press(&mut state, KeyCode::Down);
    for key in ['w', 'r'] {
        let (q, req) = manage_request(&press(&mut state, KeyCode::Char(key))).unwrap();
        assert!(
            matches!(req, BotRequest::WorkerList {task_id: Some(id), ..} if id.as_str()=="btask_1")
        );
        apply_response(&mut state, q, BotResponse::Workers { workers: vec![] });
        let text = render_text(&mut state, 80, 24);
        assert!(
            text.contains("Ship verified report") && text.contains("No Workers"),
            "{text}"
        );
    }
    press(&mut state, KeyCode::Esc);
    assert_eq!(state.active_screen, Screen::BotTasks);
    assert_eq!(state.bot_tasks.selected, 1);
    press(&mut state, KeyCode::Esc);
    assert_eq!(state.active_screen, Screen::Conversation);
}

#[test]
fn pending_session_and_enter_destination_match_on_a_short_screen() {
    use leveler_client_protocol::bot::{
        BotInteractionKind, BotInteractionState, BotInteractionView,
    };
    for kind in [
        BotInteractionKind::Approval,
        BotInteractionKind::Clarification,
    ] {
        let mut state = fresh_state();
        state.locale = leveler_tui::Locale::Zh;
        let (q, _) = manage_request(&submit_slash(&mut state, "/bot-tasks bot_alpha")).unwrap();
        let mut row = task("btask_1", BotTaskState::NeedsUser, 3);
        row.execution_session_id = Some(SessionId::new("owner-session"));
        row.description = "长文".repeat(120);
        row.title = "长标题".repeat(180);
        for (name, status) in [
            ("expired", BotInteractionState::Invalidated),
            ("live", BotInteractionState::Pending),
        ] {
            row.pending.push(BotInteractionView {
                interaction_id: name.into(),
                bot_id: row.bot_id.clone(),
                session_id: SessionId::new(format!("{name}-session")),
                workspace: None,
                workspace_kind: leveler_client_protocol::bot::BotWorkspaceKind::Projectless,
                source_id: String::new(),
                kind,
                request_id: name.into(),
                tool: None,
                summary: "确认要写入的文件".into(),
                state: status,
                created_at: String::new(),
                updated_at: String::new(),
                resolved_at: None,
            });
        }
        apply_response(&mut state, q, BotResponse::Tasks { tasks: vec![row] });
        let text = render_text(&mut state, 80, 24);
        let label = if kind == BotInteractionKind::Approval {
            "审批"
        } else {
            "澄清"
        };
        for value in [label, "live-session", "确认要写入的文件", "owner-session"] {
            assert!(text.contains(value), "{text}");
        }
        let effects = press(&mut state, KeyCode::Enter);
        assert!(
            matches!(effects.as_slice(), [Effect::Send(ClientCommand::OpenSessionFor {session_id,..})] if session_id.as_str()=="live-session")
        );
    }
}

#[test]
fn worker_verification_is_separate_from_execution_and_project_delivery() {
    let mut state = fresh_state();
    let (q, _) = manage_request(&submit_slash(&mut state, "/bot-workers bot_alpha")).unwrap();
    let mut row = worker(BotWorkerState::Completed, "bot");
    let result = row.result.as_mut().unwrap();
    result.verification =
        Some(serde_json::json!({"status":"reported","records":[{"command":"test","exit_code":1}]}));
    row.brief = format!("{}END-of-brief", "详细说明".repeat(180));
    apply_response(&mut state, q, BotResponse::Workers { workers: vec![row] });
    let text = render_text(&mut state, 80, 24);
    for value in [
        "Finished",
        "Reported only",
        "exit 1",
        "Isolated",
        "report.md",
        "worker-session-1",
    ] {
        assert!(text.contains(value), "{text}");
    }
    for _ in 0..20 {
        press(&mut state, KeyCode::PageDown);
    }
    let bottom = render_text(&mut state, 80, 24);
    assert!(bottom.contains("END-of-brief"), "{bottom}");
    press(&mut state, KeyCode::Home);
    state.bot_workers.workers[0].attempt += 1;
    let text = render_text(&mut state, 80, 24);
    assert!(
        !text.contains("report.md written") && !text.contains("Reported only"),
        "{text}"
    );
}

#[test]
fn done_alone_does_not_prove_a_main_project_delivery() {
    use leveler_client_protocol::bot_work::{BotTaskCompletionView, BotTaskEvidenceView};
    let mut state = fresh_state();
    state.locale = leveler_tui::Locale::Zh;
    let (q, _) = manage_request(&submit_slash(&mut state, "/bot-tasks bot_alpha")).unwrap();
    let mut row = task("btask_1", BotTaskState::Done, 4);
    row.completion = Some(BotTaskCompletionView {
        completed_by: "user".into(),
        completed_at: String::new(),
        user_acceptance: true,
        checks: vec![],
        evidence: vec![BotTaskEvidenceView {
            kind: "file".into(),
            worker_id: Some(BotWorkerId::new("bworker_1")),
            path: Some("report.md".into()),
            sha256: None,
            size_bytes: Some(8),
            verified: true,
            detail: "result".into(),
        }],
    });
    apply_response(&mut state, q, BotResponse::Tasks { tasks: vec![row] });
    let text = render_text(&mut state, 80, 24);
    for value in ["已完成", "人工验收", "主项目暂无已确认文件"] {
        assert!(text.contains(value), "{text}");
    }
    let file = &mut state.bot_tasks.tasks[0]
        .completion
        .as_mut()
        .unwrap()
        .evidence[0];
    file.kind = "workspace_file".into();
    file.worker_id = None;
    let text = render_text(&mut state, 80, 24);
    assert!(
        text.contains("主项目已核验") && text.contains("report.md"),
        "{text}"
    );
}

#[test]
fn create_task_with_workspace_check_and_submit_evidence() {
    let mut state = fresh_state();
    let request = submit_slash(&mut state, "/bot-tasks bot_alpha");
    let (id, _) = manage_request(&request).unwrap();
    apply_response(&mut state, id, BotResponse::Tasks { tasks: vec![] });
    press(&mut state, KeyCode::Char('n'));
    type_text(&mut state, "Write report");
    press(&mut state, KeyCode::Tab);
    type_text(&mut state, "Document findings");
    press(&mut state, KeyCode::Tab);
    type_text(&mut state, "report.md");
    let submitted = press(&mut state, KeyCode::Enter);
    let (query, request) = manage_request(&submitted).expect("create task");
    let BotRequest::TaskCreate {
        create, request_id, ..
    } = request
    else {
        panic!()
    };
    assert!(request_id.is_some());
    assert_eq!(create.title, "Write report");
    assert!(
        matches!(&create.acceptance[0].check,Some(BotTaskCheck::WorkspaceFile{path,min_bytes:1}) if path == "report.md")
    );
    let mut working = task("btask_a", BotTaskState::Working, 4);
    working.acceptance = create.acceptance.clone();
    working.execution_session_id = Some(SessionId::new("owner"));
    apply_response(
        &mut state,
        query,
        BotResponse::Task {
            task: Box::new(working),
        },
    );
    press(&mut state, KeyCode::Char('v'));
    let submitted = press(&mut state, KeyCode::Enter);
    let (_, request) = manage_request(&submitted).expect("submit for verification");
    let BotRequest::TaskComplete {
        evidence,
        expected_version,
        user_acceptance,
        ..
    } = request
    else {
        panic!()
    };
    assert_eq!(expected_version, 4);
    assert!(!user_acceptance);
    assert!(
        matches!(&evidence[0], leveler_client_protocol::bot_work::BotTaskEvidence::WorkspaceFile{path} if path == "report.md")
    );
}

#[test]
fn task_dispatch_confirms_scope_and_retries_same_worker_after_transport_loss() {
    use leveler_client_protocol::bot_work::BotWorkerWorkspaceRequest;
    let mut state = fresh_state();
    let (q, _) = manage_request(&submit_slash(&mut state, "/bot-tasks bot_alpha")).unwrap();
    apply_response(
        &mut state,
        q,
        BotResponse::Tasks {
            tasks: vec![task("btask_1", BotTaskState::Working, 2)],
        },
    );
    press(&mut state, KeyCode::Char('W'));
    assert!(render_text(&mut state, 110, 24).contains("New Worker"));
    type_text(&mut state, "Review");
    press(&mut state, KeyCode::Tab);
    type_text(&mut state, "Review README");
    press(&mut state, KeyCode::Tab);
    press(&mut state, KeyCode::Right);
    assert!(manage_request(&press(&mut state, KeyCode::Enter)).is_none());
    assert!(render_text(&mut state, 110, 24).contains("Confirm dispatch"));
    let (_, first) = manage_request(&press(&mut state, KeyCode::Char('y'))).expect("dispatch");
    let BotRequest::WorkerCreate {
        request_id: Some(ref id),
        ref create,
        ..
    } = first
    else {
        panic!()
    };
    assert_eq!(create.task_id.as_str(), "btask_1");
    assert_eq!(create.brief, "Review README");
    assert_eq!(
        create.workspace,
        BotWorkerWorkspaceRequest::Worktree { base_ref: None }
    );
    assert!(create.read_only);
    assert!(press(&mut state, KeyCode::Char('y')).is_empty());
    leveler_tui::bot_work::observe_failure(&mut state, None);
    let (q, retried) = manage_request(&press(&mut state, KeyCode::Char('y'))).expect("retry");
    assert!(matches!(retried,BotRequest::WorkerCreate{request_id:Some(retry),..} if retry==*id));
    apply_response(
        &mut state,
        q,
        BotResponse::Worker {
            worker: Box::new(worker(BotWorkerState::Running, "bot")),
        },
    );
    assert!(!render_text(&mut state, 110, 24).contains("Confirm dispatch"));
    assert!(state.bot_tasks.action_query.is_none());
}

#[test]
fn worker_scope_rejects_invalid_directory_and_requires_confirmation() {
    let mut state = fresh_state();
    let (q, _) = manage_request(&submit_slash(&mut state, "/bot-tasks bot_alpha")).unwrap();
    apply_response(
        &mut state,
        q,
        BotResponse::Tasks {
            tasks: vec![task("btask_1", BotTaskState::Working, 2)],
        },
    );
    press(&mut state, KeyCode::Char('W'));
    type_text(&mut state, "Title");
    press(&mut state, KeyCode::Tab);
    type_text(&mut state, "Description");
    press(&mut state, KeyCode::Tab);
    for _ in 0..2 {
        press(&mut state, KeyCode::Right);
    }
    assert!(press(&mut state, KeyCode::Enter).is_empty());
    assert!(render_text(&mut state, 120, 24).contains("absolute path"));
    let selected = if cfg!(windows) {
        r"C:\tmp\selected"
    } else {
        "/tmp/selected"
    };
    type_text(&mut state, selected);
    press(&mut state, KeyCode::Tab);
    press(&mut state, KeyCode::Right);
    assert!(press(&mut state, KeyCode::Enter).is_empty());
    assert!(press(&mut state, KeyCode::Esc).is_empty());
    assert!(render_text(&mut state, 120, 24).contains("New Worker"));
    press(&mut state, KeyCode::Enter);
    let (_, req) = manage_request(&press(&mut state, KeyCode::Char('y'))).unwrap();
    let BotRequest::WorkerCreate { create, .. } = req else {
        panic!()
    };
    assert!(!create.read_only);
    assert!(
        matches!(create.workspace,leveler_client_protocol::bot_work::BotWorkerWorkspaceRequest::Directory{path} if path==selected)
    );
}

#[test]
fn refresh_cannot_retarget_a_pending_worker_cancellation() {
    let mut state = fresh_state();
    let effects = submit_slash(&mut state, "/bot-workers bot_alpha");
    let (query, _) = manage_request(&effects).unwrap();
    let first = worker(BotWorkerState::Running, "bot");
    let mut second = first.clone();
    second.id = "bworker_2".into();
    apply_response(
        &mut state,
        query,
        BotResponse::Workers {
            workers: vec![first.clone(), second.clone()],
        },
    );
    let (refresh, _) = manage_request(&press(&mut state, KeyCode::Char('r'))).unwrap();
    press(&mut state, KeyCode::Char('c'));
    apply_response(
        &mut state,
        refresh,
        BotResponse::Workers {
            workers: vec![second, first],
        },
    );
    let (_, request) = manage_request(&press(&mut state, KeyCode::Char('y'))).unwrap();
    assert!(
        matches!(request,BotRequest::WorkerCancel {worker_id,..} if worker_id.as_str()=="bworker_1")
    );
}

#[test]
fn long_dispatch_still_shows_focus_and_review_preserves_scope() {
    let mut state = fresh_state();
    let (q, _) = manage_request(&submit_slash(&mut state, "/bot-tasks bot_alpha")).unwrap();
    apply_response(
        &mut state,
        q,
        BotResponse::Tasks {
            tasks: vec![task("btask_1", BotTaskState::Working, 3)],
        },
    );
    press(&mut state, KeyCode::Char('W'));
    type_text(&mut state, "Review");
    press(&mut state, KeyCode::Tab);
    let brief = "Read the following carefully. ".repeat(120) + "end-of-input";
    reduce(&mut state, Action::Paste(brief.clone()));
    let text = render_text(&mut state, 80, 24);
    assert!(text.contains("end-of-input▏"), "{text}");
    press(&mut state, KeyCode::Tab);
    press(&mut state, KeyCode::Right);
    press(&mut state, KeyCode::Tab);
    let text = render_text(&mut state, 80, 24);
    assert!(text.contains("yes▏"), "{text}");
    assert!(press(&mut state, KeyCode::Enter).is_empty());
    let text = render_text(&mut state, 80, 24);
    for value in ["Confirm dispatch", "Read-only", "worktree", "bot_alpha"] {
        assert!(text.contains(value), "{text}");
    }
    assert!(reduce(&mut state, Action::Paste("y\n".into())).is_empty());
    assert!(press(&mut state, KeyCode::Enter).is_empty());
    let (_, req) = manage_request(&press(&mut state, KeyCode::Char('y'))).unwrap();
    let BotRequest::WorkerCreate { create, .. } = req else {
        panic!()
    };
    assert!(create.read_only);
    assert_eq!(create.brief, brief);
}

#[test]
fn continuing_a_worker_shows_the_end_of_pasted_text_and_keeps_newlines() {
    let mut state = fresh_state();
    let (q, _) = manage_request(&submit_slash(&mut state, "/bot-workers bot_alpha")).unwrap();
    apply_response(
        &mut state,
        q,
        BotResponse::Workers {
            workers: vec![worker(BotWorkerState::Completed, "bot")],
        },
    );
    press(&mut state, KeyCode::Char('m'));
    let text = "Review this first\n".repeat(240) + "final line";
    assert!(reduce(&mut state, Action::Paste(text.clone())).is_empty());
    let screen = render_text(&mut state, 80, 24);
    assert!(screen.contains("final line▌"), "{screen}");
    let (_, req) = manage_request(&press(&mut state, KeyCode::Enter)).unwrap();
    assert!(matches!(req,BotRequest::WorkerContinue{content,..} if content==text));
}

#[test]
fn current_bot_skips_picker_and_names_the_owner() {
    for cmd in ["/bot-workers", "/bot-tasks"] {
        let mut state = fresh_state();
        state.session_identity = Some(leveler_client_protocol::UiSessionIdentity {
            kind: "bot".into(),
            id: "bot_alpha".into(),
            name: "Report writer".into(),
            worker_id: None,
            worker_title: None,
        });
        let (_, req) = manage_request(&submit_slash(&mut state, cmd)).unwrap();
        assert!(
            matches!(req,BotRequest::WorkerList{bot_ref,..}|BotRequest::TaskList{bot_ref,..} if bot_ref=="bot_alpha")
        );
        let screen = render_text(&mut state, 80, 24);
        assert!(screen.contains("Report writer"), "{screen}");
        press(&mut state, KeyCode::Esc);
        assert_eq!(state.active_screen, Screen::Conversation);
    }
}

#[test]
fn task_and_worker_confirmations_only_accept_deliberate_yes() {
    for (cmd, key) in [
        ("/bot-tasks bot_alpha", 'c'),
        ("/bot-workers bot_alpha", 'c'),
        ("/bot-workers bot_alpha", 'x'),
    ] {
        let mut state = fresh_state();
        let (q, _) = manage_request(&submit_slash(&mut state, cmd)).unwrap();
        let response = if state.active_screen == Screen::BotTasks {
            BotResponse::Tasks {
                tasks: vec![task("btask_1", BotTaskState::Working, 3)],
            }
        } else {
            BotResponse::Workers {
                workers: vec![worker(
                    if key == 'x' {
                        BotWorkerState::Completed
                    } else {
                        BotWorkerState::Running
                    },
                    "bot",
                )],
            }
        };
        apply_response(&mut state, q, response);
        assert!(press(&mut state, KeyCode::Char(key)).is_empty());
        assert!(reduce(&mut state, Action::Paste("y\n".into())).is_empty());
        assert!(press(&mut state, KeyCode::Enter).is_empty());
        assert!(manage_request(&press(&mut state, KeyCode::Char('y'))).is_some());
    }
}

#[test]
fn late_start_reply_does_not_move_the_parent_of_an_open_worker_list() {
    let mut state = fresh_state();
    let (q, _) = manage_request(&submit_slash(&mut state, "/bot-tasks bot_alpha")).unwrap();
    apply_response(
        &mut state,
        q,
        BotResponse::Tasks {
            tasks: vec![
                task("a", BotTaskState::Planned, 1),
                task("b", BotTaskState::Working, 3),
            ],
        },
    );
    let (start, _) = manage_request(&press(&mut state, KeyCode::Char('s'))).unwrap();
    press(&mut state, KeyCode::Down);
    let (_, list) = manage_request(&press(&mut state, KeyCode::Char('w'))).unwrap();
    assert!(matches!(list,BotRequest::WorkerList{task_id:Some(id),..} if id.as_str()=="b"));
    apply_response(
        &mut state,
        start,
        BotResponse::Task {
            task: Box::new(task("a", BotTaskState::Working, 2)),
        },
    );
    press(&mut state, KeyCode::Esc);
    assert_eq!(state.active_screen, Screen::BotTasks);
    assert_eq!(
        state.bot_tasks.tasks[state.bot_tasks.selected].id.as_str(),
        "b"
    );
    assert_eq!(state.bot_tasks.tasks[0].version, 2);
}
