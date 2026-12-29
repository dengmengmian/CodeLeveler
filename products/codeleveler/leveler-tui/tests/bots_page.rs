//! Headless `/bots` page checks through the real reducer and painted frame:
//! runtime projection, `/bot` disambiguation, create/edit and SOUL flows,
//! delete confirmation, scoped conversation entry and Bot identity badge.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use leveler_client_protocol::bot::{
    BotAttentionItem, BotAttentionKind, BotConfig, BotId, BotInteractionKind, BotInteractionState,
    BotInteractionView, BotLifecycle, BotRequest, BotResponse, BotRuntimeState, BotSessionView,
    BotView,
};
use leveler_client_protocol::{
    ClientCommand, CommandId, PermissionContract, PermissionProfile, RuntimeEvent, SessionId,
    UiSessionIdentity, UiSessionSnapshot,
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
            session_id: SessionId::new("bots-page"),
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

fn press(state: &mut AppState, code: KeyCode) -> Vec<Effect> {
    reduce(state, Action::Key(KeyEvent::new(code, KeyModifiers::NONE)))
}

fn bot_view(
    id: &str,
    name: &str,
    lifecycle: BotLifecycle,
    accessible: bool,
    runtime: BotRuntimeState,
) -> BotView {
    BotView {
        id: BotId::new(id),
        name: name.into(),
        description: "Keeps shared work honest".into(),
        lifecycle,
        config: BotConfig {
            model: None,
            default_workspace: Some("/tmp/workspace-a".into()),
            permission_mode: PermissionProfile::RequestApproval,
        },
        config_version: 3,
        soul: "# Alpha SOUL\n\nKeep context bounded.\n".into(),
        soul_error: None,
        soul_version: 2,
        soul_sha256: "a".repeat(64),
        accessible_here: accessible,
        runtime_state: runtime,
        sessions: vec![BotSessionView {
            session_id: SessionId::new("bot-session-1"),
            workspace: Some("/tmp/workspace-a".into()),
            workspace_kind: leveler_client_protocol::bot::BotWorkspaceKind::Project,
            source_id: "test-source".into(),
            title: Some("Alpha chat".into()),
            goal: "interactive session".into(),
            status: "running".into(),
            model: None,
            runtime_state: BotRuntimeState::NeedsUser,
            pending_count: 1,
            updated_at: "2026-12-25T00:00:00Z".into(),
            archived: false,
            worker_id: None,
            worker_title: None,
        }],
        attention: accessible.then(|| {
            vec![BotAttentionItem {
                key: format!("request-{id}"),
                kind: BotAttentionKind::Approval,
                summary: "Review access".into(),
                created_at: "2026-12-25T00:00:00Z".into(),
                task_id: None,
                worker_id: None,
                task_title: None,
                worker_title: None,
                group_id: None,
                member_id: None,
                session_id: Some(SessionId::new("bot-session-1")),
                workspace: Some("/tmp/workspace-a".into()),
                workspace_kind: Some(leveler_client_protocol::bot::BotWorkspaceKind::Project),
                source_id: Some("test-source".into()),
                conversation_id: None,
                automation_id: None,
            }]
        }),
        pending: vec![BotInteractionView {
            interaction_id: "int_1".into(),
            bot_id: BotId::new(id),
            session_id: SessionId::new("bot-session-1"),
            workspace: Some("/tmp/workspace-a".into()),
            workspace_kind: leveler_client_protocol::bot::BotWorkspaceKind::Project,
            source_id: "test-source".into(),
            kind: BotInteractionKind::Approval,
            request_id: "appr_1".into(),
            tool: Some("command".into()),
            summary: "Run a risky command".into(),
            state: BotInteractionState::Pending,
            created_at: "2026-12-25T00:00:00Z".into(),
            updated_at: "2026-12-25T00:00:00Z".into(),
            resolved_at: None,
        }],
        created_at: "2026-12-25T00:00:00Z".into(),
        updated_at: "2026-12-25T00:00:00Z".into(),
        archived_at: None,
    }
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

fn list_query(effects: &[Effect]) -> Option<CommandId> {
    effects.iter().find_map(|effect| match effect {
        Effect::Send(ClientCommand::ManageBots {
            query_id, request, ..
        }) if matches!(request.as_ref(), BotRequest::List) => Some(query_id.clone()),
        _ => None,
    })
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

fn refresh_list(state: &mut AppState, bots: Vec<BotView>) {
    state.composer.replace("/bots");
    let effects = press(state, KeyCode::Enter);
    let query = list_query(&effects).expect("list query");
    apply_response(state, query, BotResponse::List { bots });
}

#[test]
fn bots_page_paints_real_runtime_state_pending_and_workspace_access() {
    let mut state = fresh_state();
    refresh_list(
        &mut state,
        vec![
            bot_view(
                "bot_alpha",
                "Alpha Bot",
                BotLifecycle::Active,
                true,
                BotRuntimeState::NeedsUser,
            ),
            bot_view(
                "bot_beta",
                "Beta Bot",
                BotLifecycle::Paused,
                false,
                BotRuntimeState::Unknown,
            ),
        ],
    );
    assert_eq!(state.active_screen, Screen::Bots);
    assert_eq!(state.bots.list.len(), 2);
    assert_eq!(state.bots.selected, 0);

    let text = render_text(&mut state, 100, 30);
    assert!(text.contains("持久 Bot"), "{text}");
    assert!(text.contains("Alpha Bot"), "{text}");
    assert!(text.contains("已启用"), "{text}");
    assert!(text.contains("需要处理"), "{text}");
    assert!(text.contains("[1!]"), "pending marker is visible: {text}");
    assert!(text.contains("待处理"), "pending interaction row: {text}");
    assert!(text.contains("Alpha SOUL"), "{text}");
    assert!(text.contains("Beta Bot"), "{text}");
    press(&mut state, KeyCode::Down);
    assert_eq!(state.bots.selected, 1);
    let beta_text = render_text(&mut state, 100, 30);
    assert!(
        beta_text.contains("默认项目仅用于新会话预选"),
        "{beta_text}"
    );

    // A click selects the painted row, and narrow frames still render it.
    let mut second = fresh_state();
    refresh_list(
        &mut second,
        vec![bot_view(
            "bot_alpha",
            "Alpha Bot",
            BotLifecycle::Active,
            true,
            BotRuntimeState::Running,
        )],
    );
    let narrow = render_text(&mut second, 32, 14);
    assert!(narrow.contains("Alpha"), "{narrow}");
    assert_eq!(second.screen_rows.len(), 1);
    assert_eq!(second.screen_rows[0].1, "bot_alpha");
    let key = second.screen_rows[0].1.clone();
    leveler_tui::bots::select_row(&mut second, &key);
    assert_eq!(second.bots.selected, 0);
}

#[test]
fn slash_bot_reports_ambiguous_names_with_candidates_and_never_picks_one() {
    let mut state = fresh_state();
    state.composer.replace("/bot Shared Name");
    let effects = press(&mut state, KeyCode::Enter);
    let (query, bot_ref) = effects
        .iter()
        .find_map(|effect| match effect {
            Effect::Send(ClientCommand::ManageBots {
                query_id, request, ..
            }) => match request.as_ref() {
                BotRequest::OpenChat { bot_ref, .. } => Some((query_id.clone(), bot_ref.clone())),
                _ => None,
            },
            _ => None,
        })
        .expect("slash /bot sends OpenChat");
    assert_eq!(bot_ref, "Shared Name");
    assert_eq!(state.bots.chat_query.as_ref(), Some(&query));

    apply_response(
        &mut state,
        query,
        BotResponse::Error {
            code: "ambiguous".into(),
            message: "multiple Bots named `Shared Name`; choose by id: bot_one, bot_two".into(),
            current_version: None,
            candidates: vec![
                leveler_client_protocol::bot::BotCandidate {
                    id: BotId::new("bot_one"),
                    name: "Shared Name".into(),
                    lifecycle: BotLifecycle::Active,
                    default_workspace: Some("/w1".into()),
                },
                leveler_client_protocol::bot::BotCandidate {
                    id: BotId::new("bot_two"),
                    name: "Shared Name".into(),
                    lifecycle: BotLifecycle::Paused,
                    default_workspace: Some("/w2".into()),
                },
            ],
        },
    );
    assert!(state.bots.chat_query.is_none(), "the query latch releases");
    let notice = state.notification.as_ref().expect("visible refusal");
    assert!(
        notice.message.contains("multiple Bots"),
        "{}",
        notice.message
    );
    assert!(notice.message.contains("bot_one"), "{}", notice.message);
    assert!(notice.message.contains("bot_two"), "{}", notice.message);
}

#[test]
fn create_form_submits_typed_fields_and_errors_stay_in_the_form() {
    let mut state = fresh_state();
    state.repository = Some("/tmp/workspace-a".into());
    refresh_list(&mut state, Vec::new());
    press(&mut state, KeyCode::Char('c'));
    assert!(state.bots.form.is_some());
    reduce(&mut state, Action::Paste("Maker".into()));
    press(&mut state, KeyCode::Tab);
    reduce(&mut state, Action::TextInput("Form Bot".into()));
    assert!(state.composer.is_empty());
    let effects = press(&mut state, KeyCode::Enter);
    let (query, create) = effects
        .iter()
        .find_map(|effect| match effect {
            Effect::Send(ClientCommand::ManageBots {
                query_id, request, ..
            }) => match request.as_ref() {
                BotRequest::Create { create, .. } => Some((query_id.clone(), create.clone())),
                _ => None,
            },
            _ => None,
        })
        .expect("create command");
    assert_eq!(create.name, "Form Bot");
    assert_eq!(create.description, "Maker");
    assert!(create.permission_mode.is_none());
    assert_eq!(create.default_workspace, None);
    assert!(state.bots.form.as_ref().unwrap().submitting);

    let mut created = bot_view(
        "bot_form",
        "Form Bot",
        BotLifecycle::Active,
        true,
        BotRuntimeState::Idle,
    );
    created.description = "Maker".into();
    created.soul = "# Form Bot\n".into();
    let opened = apply_response(
        &mut state,
        query,
        BotResponse::Bot {
            bot: Box::new(created),
        },
    );
    assert!(state.bots.form.is_none(), "success closes the form");
    assert_eq!(state.bots.list.len(), 1);
    assert_eq!(state.bots.list[0].name, "Form Bot");
    assert!(
        state
            .bots
            .notice
            .as_deref()
            .is_some_and(|text| text.contains("Form Bot")),
        "{:?}",
        state.bots.notice
    );

    assert!(opened.iter().any(|effect| matches!(effect, Effect::Send(ClientCommand::ManageBots {request,..}) if matches!(request.as_ref(), BotRequest::OpenChat {bot_ref,new_session:false,..} if bot_ref=="bot_form"))));

    let mut state = fresh_state();
    state.repository = Some("/tmp/workspace-a".into());
    refresh_list(&mut state, Vec::new());
    // A rejected create keeps the form editable with the error visible.
    press(&mut state, KeyCode::Char('c'));
    for ch in "Bad Bot".chars() {
        press(&mut state, KeyCode::Char(ch));
    }
    let effects = press(&mut state, KeyCode::Enter);
    let query = effects
        .iter()
        .find_map(|effect| match effect {
            Effect::Send(ClientCommand::ManageBots { query_id, .. }) => Some(query_id.clone()),
            _ => None,
        })
        .expect("create command");
    apply_response(
        &mut state,
        query,
        BotResponse::Error {
            code: "invalid".into(),
            message: "unknown tool `nope`".into(),
            current_version: None,
            candidates: Vec::new(),
        },
    );
    let form = state.bots.form.as_ref().expect("form stays open on error");
    assert!(!form.submitting);
    assert_eq!(form.error.as_deref(), Some("unknown tool `nope`"));
    let text = render_text(&mut state, 100, 30);
    assert!(text.contains("unknown tool"), "{text}");
}

#[test]
fn chat_entry_opens_the_typed_session_and_shows_the_bot_identity_badge() {
    let mut state = fresh_state();
    let alpha = bot_view(
        "bot_alpha",
        "Alpha Bot",
        BotLifecycle::Active,
        true,
        BotRuntimeState::Idle,
    );
    refresh_list(&mut state, vec![alpha.clone()]);
    let effects = press(&mut state, KeyCode::Enter);
    let query = effects
        .iter()
        .find_map(|effect| match effect {
            Effect::Send(ClientCommand::ManageBots {
                query_id, request, ..
            }) if matches!(request.as_ref(), BotRequest::OpenChat { .. }) => Some(query_id.clone()),
            _ => None,
        })
        .expect("Enter opens the Bot chat");
    let effects = apply_response(
        &mut state,
        query,
        BotResponse::Chat {
            bot_id: BotId::new("bot_alpha"),
            session_id: SessionId::new("bot-session-1"),
            created: false,
            bot: Box::new(alpha),
        },
    );
    assert_eq!(state.active_screen, Screen::Conversation);
    assert!(
        effects.iter().any(|effect| matches!(
            effect,
            Effect::Send(ClientCommand::OpenSessionFor { session_id, .. })
                if session_id.as_str() == "bot-session-1"
        )),
        "switching to the Bot conversation asks the host for its typed session: {effects:?}"
    );

    let snapshot = UiSessionSnapshot {
        identity: Some(UiSessionIdentity {
            kind: "bot".into(),
            id: "bot_alpha".into(),
            name: "Alpha Bot".into(),
            worker_id: None,
            worker_title: None,
        }),
        history: None,
        id: SessionId::new("bot-session-1"),
        execution_workspace: None,
        repository: Some("/tmp/workspace-a".into()),
        task_status: None,
        task_terminal: None,
        goal: "interactive session".into(),
        title: Some("Alpha chat".into()),
        model: None,
        configured_model: None,
        model_switch: None,
        mode: PermissionProfile::RequestApproval,
        permission_contract: PermissionContract::V2,
        branch: Some("main".into()),
        status: "idle".into(),
        finalization_stage: None,
        messages: Vec::new(),
        pending_interactions: Vec::new(),
        available_models: Vec::new(),
        vision: false,
        last_sequence: Some(4),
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
    let _ = reduce(
        &mut state,
        Action::Runtime(RuntimeEvent::SessionOpened { session: snapshot }),
    );
    assert_eq!(
        state.session_identity.as_ref().map(|id| id.name.as_str()),
        Some("Alpha Bot")
    );
    let text = render_text(&mut state, 120, 30);
    assert!(
        text.contains("Bot Alpha Bot"),
        "header carries identity: {text}"
    );

    // An ordinary session snapshot clears the identity badge.
    state.session_identity = None;
    let text = render_text(&mut state, 120, 30);
    assert!(!text.contains("Bot Alpha Bot"), "{text}");
}

#[test]
fn soul_editor_and_delete_confirmation_use_typed_commands() {
    let mut state = fresh_state();
    let alpha = bot_view(
        "bot_alpha",
        "Alpha Bot",
        BotLifecycle::Active,
        true,
        BotRuntimeState::Idle,
    );
    refresh_list(&mut state, vec![alpha]);

    let effects = press(&mut state, KeyCode::Char('s'));
    assert!(effects.iter().any(|effect| matches!(
        effect,
        Effect::OpenExternalEditor { text } if text == "# Alpha SOUL\n\nKeep context bounded.\n"
    )));
    assert!(state.bots.soul_edit.is_some());
    let effects = reduce(
        &mut state,
        Action::EditorFinished(Ok("# Alpha SOUL v2\n".into())),
    );
    let (query, set_soul) = effects
        .iter()
        .find_map(|effect| match effect {
            Effect::Send(ClientCommand::ManageBots {
                query_id, request, ..
            }) => match request.as_ref() {
                BotRequest::SetSoul {
                    expected_version,
                    expected_soul_sha256,
                    soul,
                    ..
                } => Some((
                    query_id.clone(),
                    (
                        *expected_version,
                        expected_soul_sha256.clone(),
                        soul.clone(),
                    ),
                )),
                _ => None,
            },
            _ => None,
        })
        .expect("SOUL update command");
    assert_eq!(set_soul.0, 3);
    assert_eq!(set_soul.1, Some("a".repeat(64)));
    assert_eq!(set_soul.2, "# Alpha SOUL v2\n");
    let mut updated = bot_view(
        "bot_alpha",
        "Alpha Bot",
        BotLifecycle::Active,
        true,
        BotRuntimeState::Idle,
    );
    updated.soul = "# Alpha SOUL v2\n".into();
    updated.soul_version = 3;
    updated.config_version = 4;
    updated.soul_sha256 = "b".repeat(64);
    let _ = apply_response(
        &mut state,
        query,
        BotResponse::Bot {
            bot: Box::new(updated),
        },
    );

    // Delete requires confirmation and never fires on n/Esc.
    let effects = press(&mut state, KeyCode::Char('d'));
    assert!(effects.is_empty());
    assert_eq!(state.bots.confirm_delete.as_deref(), Some("bot_alpha"));
    let text = render_text(&mut state, 100, 24);
    assert!(press(&mut state, KeyCode::Enter).is_empty());
    assert!(
        text.contains("确认删除 Bot") && text.contains("Alpha Bot") && text.contains("bot_alpha"),
        "{text}"
    );
    assert!(press(&mut state, KeyCode::Char('n')).is_empty());
    assert!(state.bots.confirm_delete.is_none());
    press(&mut state, KeyCode::Char('d'));
    let effects = press(&mut state, KeyCode::Char('y'));
    assert!(effects.iter().any(|effect| matches!(
        effect,
        Effect::Send(ClientCommand::ManageBots { request, .. })
            if matches!(request.as_ref(), BotRequest::Delete { .. })
    )));
}

#[test]
fn bot_conversation_never_requests_automatic_idle_assists() {
    let mut state = fresh_state();
    state.session_identity = Some(UiSessionIdentity {
        kind: "bot".into(),
        id: "bot_alpha".into(),
        name: "Alpha Bot".into(),
        worker_id: None,
        worker_title: None,
    });
    assert!(
        leveler_tui::away_summary::request(&mut state).is_none(),
        "a Bot conversation must not start an automatic recap model call"
    );
    assert!(!state.away_summary_pending);
}

#[test]
fn needs_you_opens_the_pending_session_without_consuming_approval() {
    let mut state = fresh_state();
    refresh_list(
        &mut state,
        vec![bot_view(
            "bot_alpha",
            "Alpha Bot",
            BotLifecycle::Active,
            true,
            BotRuntimeState::NeedsUser,
        )],
    );
    let effects = press(&mut state, KeyCode::Char('!'));
    assert!(
        matches!(effects.as_slice(),[Effect::Send(ClientCommand::OpenSessionFor { session_id,.. })] if session_id.as_str()=="bot-session-1")
    );
    assert_eq!(state.active_screen, Screen::Conversation);
    assert_eq!(
        state.bots.list[0].pending[0].state,
        BotInteractionState::Pending
    );
}

#[test]
fn bots_page_creates_group_from_explicit_member_ids() {
    let mut state = fresh_state();
    refresh_list(
        &mut state,
        vec![
            bot_view(
                "alpha",
                "Alpha",
                BotLifecycle::Active,
                true,
                BotRuntimeState::Idle,
            ),
            bot_view(
                "beta",
                "Beta",
                BotLifecycle::Active,
                true,
                BotRuntimeState::Idle,
            ),
        ],
    );
    press(&mut state, KeyCode::Char('g'));
    assert!(render_text(&mut state, 120, 30).contains("新建群组"));
    for ch in "Release".chars() {
        press(&mut state, KeyCode::Char(ch));
    }
    for _ in 0..2 {
        press(&mut state, KeyCode::Down);
        press(&mut state, KeyCode::Char(' '));
    }
    let effects = press(&mut state, KeyCode::Enter);
    assert!(effects.iter().any(
        |e| matches!(e, Effect::Send(ClientCommand::ManageBots{request,..})
        if matches!(request.as_ref(), BotRequest::GroupCreate{name,members,..}
        if name=="Release" && members==&[BotId::new("alpha"),BotId::new("beta")]))
    ));
}

fn mixed_group(state: &mut AppState) -> leveler_client_protocol::bot::BotGroup {
    state.composer.replace("/bots");
    let effects = press(state, KeyCode::Enter);
    let list = list_query(&effects).unwrap();
    let groups = effects
        .iter()
        .find_map(|e| match e {
            Effect::Send(ClientCommand::ManageBots {
                query_id, request, ..
            }) if matches!(request.as_ref(), BotRequest::GroupList) => Some(query_id.clone()),
            _ => None,
        })
        .unwrap();
    let group = leveler_client_protocol::bot::BotGroup {
        id: "g1".into(),
        name: "Release".into(),
        members: vec![BotId::new("alpha"), BotId::new("beta")],
        sessions: Default::default(),
        conversations: Vec::new(),
        version: 4,
        roles: Default::default(),
        mode: Default::default(),
        leader: None,
        dissolved: false,
        messages: vec![],
        handoffs: vec![],
        budget: Default::default(),
        task_usage: vec![],
        created_at: "2026-12-26T00:00:00Z".into(),
    };
    let mut first = bot_view(
        "alpha",
        "Alpha",
        BotLifecycle::Active,
        true,
        BotRuntimeState::Idle,
    );
    first.updated_at = "2026-12-27T00:00:00Z".into();
    let second = bot_view(
        "beta",
        "Beta",
        BotLifecycle::Active,
        true,
        BotRuntimeState::Idle,
    );
    apply_response(
        state,
        list,
        BotResponse::List {
            bots: vec![first, second],
        },
    );
    apply_response(
        state,
        groups,
        BotResponse::Groups {
            groups: vec![group.clone()],
        },
    );
    let text = render_text(state, 125, 28);
    assert!(text.find("Alpha").unwrap() < text.find("Release").unwrap());
    press(state, KeyCode::Down);
    assert!(render_text(state, 125, 28).contains("选择接收者"));
    group
}

#[test]
fn project_picker_lists_known_contexts_and_sets_placement_without_internal_ids() {
    let mut state = fresh_state();
    state.repository = Some("/tmp/current-project".into());
    let bot = bot_view(
        "alpha",
        "Alpha",
        BotLifecycle::Active,
        true,
        BotRuntimeState::Idle,
    );
    refresh_list(&mut state, vec![bot]);
    press(&mut state, KeyCode::Char('P'));
    let picker = state.bots.project_picker.as_ref().expect("project picker");
    assert!(matches!(
        picker.choices[0],
        leveler_tui::bots::PlacementChoice::FollowContext
    ));
    assert!(
        picker
            .choices
            .iter()
            .any(|choice| matches!(choice, leveler_tui::bots::PlacementChoice::NoProject))
    );
    let mut found_bot_project: Option<usize> = None;
    let mut found_current = false;
    let mut enter_path = None;
    for (index, choice) in picker.choices.iter().enumerate() {
        match choice {
            leveler_tui::bots::PlacementChoice::Project(path) if path == "/tmp/workspace-a" => {
                found_bot_project = Some(index);
            }
            leveler_tui::bots::PlacementChoice::Project(path) if path == "/tmp/current-project" => {
                found_current = true;
            }
            leveler_tui::bots::PlacementChoice::EnterPath => enter_path = Some(index),
            _ => {}
        }
    }
    assert!(found_current, "current project is offered");
    let index = found_bot_project.expect("Bot default project is offered");
    state.bots.project_picker.as_mut().unwrap().selected = index;
    press(&mut state, KeyCode::Enter);
    assert!(state.bots.project_picker.is_none());
    assert!(matches!(
        state.bots.placement.as_ref(),
        Some(leveler_client_protocol::bot::BotSessionPlacement::Project { path }) if path == "/tmp/workspace-a"
    ));
    // Reopen and use the explicit path input without embedding ids.
    press(&mut state, KeyCode::Char('P'));
    let enter_index = {
        let picker = state.bots.project_picker.as_ref().unwrap();
        picker
            .choices
            .iter()
            .position(|choice| matches!(choice, leveler_tui::bots::PlacementChoice::EnterPath))
            .expect("manual path choice")
    };
    state.bots.project_picker.as_mut().unwrap().selected = enter_index;
    press(&mut state, KeyCode::Enter);
    for ch in "/tmp".chars() {
        press(&mut state, KeyCode::Char(ch));
    }
    press(&mut state, KeyCode::Enter);
    assert!(state.bots.project_picker.is_none());
    assert!(matches!(
        state.bots.placement.as_ref(),
        Some(leveler_client_protocol::bot::BotSessionPlacement::Project { path }) if path.ends_with("/tmp")
    ));
    let _ = enter_path;
    // Follow current context clears the override.
    press(&mut state, KeyCode::Char('P'));
    state.bots.project_picker.as_mut().unwrap().selected = 0;
    press(&mut state, KeyCode::Enter);
    assert!(state.bots.placement.is_none());
}

#[test]
fn project_picker_keeps_the_launch_project_after_switching_to_another_project() {
    let mut state = fresh_state();
    state.launch_repository = Some("/tmp/launch-project".into());
    state.repository = Some("/tmp/other-project".into());
    refresh_list(
        &mut state,
        vec![bot_view(
            "alpha",
            "Alpha",
            BotLifecycle::Active,
            true,
            BotRuntimeState::Idle,
        )],
    );
    press(&mut state, KeyCode::Char('P'));
    let picker = state.bots.project_picker.as_ref().expect("project picker");
    let projects: Vec<&str> = picker
        .choices
        .iter()
        .filter_map(|choice| match choice {
            leveler_tui::bots::PlacementChoice::Project(path) => Some(path.as_str()),
            _ => None,
        })
        .collect();
    assert!(projects.contains(&"/tmp/launch-project"), "{projects:?}");
    assert!(projects.contains(&"/tmp/other-project"), "{projects:?}");
}

#[test]
fn ctrl_p_opens_bots_without_consuming_the_composer_draft() {
    let mut state = fresh_state();
    state.composer.insert_str("unsent draft");
    reduce(
        &mut state,
        Action::Key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::CONTROL)),
    );
    assert_eq!(state.active_screen, Screen::Bots);
    assert_eq!(state.composer.canonical_text(), "unsent draft");
}

#[test]
fn conversation_picker_opens_selected_group_conversation_explicitly() {
    let mut state = fresh_state();
    mixed_group(&mut state);
    state.bots.conversation_picker = Some(leveler_tui::bots::ConversationPicker {
        choices: vec![
            leveler_tui::bots::ConversationChoice::NewContext,
            leveler_tui::bots::ConversationChoice::Existing {
                id: "conv-project-a".into(),
                label: "conv-project-a · /tmp/workspace-a".into(),
            },
        ],
        selected: 1,
    });
    let effects = press(&mut state, KeyCode::Enter);
    assert!(state.bots.conversation_picker.is_none());
    assert_eq!(state.bots.conversation.as_deref(), Some("conv-project-a"));
    assert!(
        effects.iter().any(|effect| matches!(
            effect,
            Effect::Send(ClientCommand::ManageBots { request, .. })
                if matches!(request.as_ref(), BotRequest::GroupOpen {
                    conversation_id: Some(id), placement: None, ..
                } if id == "conv-project-a")
        )),
        "{effects:?}"
    );
}

#[test]
fn mixed_row_opens_only_selected_recipient_and_never_falls_back_to_private_chat() {
    for valid in [false, true] {
        let mut state = fresh_state();
        let mut group = mixed_group(&mut state);
        press(&mut state, KeyCode::Right);
        let effects = press(&mut state, KeyCode::Enter);
        let id = effects
            .iter()
            .find_map(|e| match e {
                Effect::Send(ClientCommand::ManageBots {
                    query_id, request, ..
                }) if matches!(request.as_ref(),BotRequest::GroupOpen{group_id,member,..}
                if group_id=="g1"&&member.as_str()=="beta") =>
                {
                    Some(query_id.clone())
                }
                _ => None,
            })
            .unwrap();
        group
            .sessions
            .insert(BotId::new("alpha"), SessionId::new("another"));
        if valid {
            group
                .sessions
                .insert(BotId::new("beta"), SessionId::new("target"));
        }
        let effects = apply_response(&mut state, id, BotResponse::Group { group });
        let sessions = effects
            .iter()
            .filter_map(|e| match e {
                Effect::Send(ClientCommand::OpenSessionFor { session_id, .. }) => {
                    Some(session_id.as_str())
                }
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(sessions, if valid { vec!["target"] } else { vec![] });
        assert_eq!(
            state.active_screen,
            if valid {
                Screen::Conversation
            } else {
                Screen::Bots
            }
        );
    }
}

#[test]
fn group_history_scrolls_wrapped_rows_and_shows_the_selected_recipient() {
    let mut state = fresh_state();
    let mut group = mixed_group(&mut state);
    press(&mut state, KeyCode::Right);
    let detail = render_text(&mut state, 85, 18);
    assert!(detail.contains("› @Beta"), "{detail}");
    assert!(detail.contains("私聊独立"), "{detail}");
    let effects = press(&mut state, KeyCode::Char('h'));
    let id = effects.iter().find_map(|e| match e {
        Effect::Send(ClientCommand::ManageBots {query_id, request, ..})
            if matches!(request.as_ref(), BotRequest::GroupGet { group_id } if group_id == "g1") =>
            Some(query_id.clone()),
        _=>None,
    }).unwrap();
    group
        .messages
        .push(leveler_client_protocol::bot::BotGroupMessage {
            member: BotId::new("beta"),
            ordinal: 0,
            created_at: group.created_at.clone(),
            from_user: true,
            text: format!("First\n{}Last", "long text ".repeat(160)),
        });
    apply_response(&mut state, id, BotResponse::Group { group });
    let bottom = render_text(&mut state, 60, 16);
    assert!(
        bottom.contains("Last") && !bottom.contains("First"),
        "{bottom}"
    );
    for _ in 0..50 {
        press(&mut state, KeyCode::Up);
    }
    let top = render_text(&mut state, 60, 16);
    assert!(top.contains("First") && !top.contains("Last"), "{top}");
    press(&mut state, KeyCode::Esc);
    assert!(render_text(&mut state, 85, 18).contains("› @Beta"));
}

#[test]
fn group_edits_and_dissolution_bind_the_observed_version() {
    let mut state = fresh_state();
    mixed_group(&mut state);
    press(&mut state, KeyCode::Char('e'));
    press(&mut state, KeyCode::Char('2'));
    let request = press(&mut state, KeyCode::Enter);
    assert!(request.iter().any(|e|matches!(e,Effect::Send(ClientCommand::ManageBots{request,..}) if matches!(request.as_ref(),BotRequest::GroupUpdate{expected_version:4,name,..} if name=="Release2"))));
    let mut state = fresh_state();
    mixed_group(&mut state);
    assert!(press(&mut state, KeyCode::Char('d')).is_empty());
    assert!(press(&mut state, KeyCode::Enter).is_empty());
    let request = press(&mut state, KeyCode::Char('y'));
    assert!(request.iter().any(|e|matches!(e,Effect::Send(ClientCommand::ManageBots{request,..}) if matches!(request.as_ref(),BotRequest::GroupDissolve{expected_version:4,group_id} if group_id=="g1"))));
}

#[test]
fn group_handoffs_link_to_the_senders_exact_task_and_worker() {
    use leveler_client_protocol::bot::BotGroupHandoff;
    use leveler_client_protocol::bot_work::BotWorkerState;
    for key in ['t', 'w'] {
        let mut state = fresh_state();
        let mut group = mixed_group(&mut state);
        let effects = press(&mut state, KeyCode::Char('w'));
        let id = effects.iter().find_map(|e| match e {
            Effect::Send(ClientCommand::ManageBots {query_id, request, ..})
                if matches!(request.as_ref(), BotRequest::GroupGet { group_id } if group_id == "g1") =>
                Some(query_id.clone()),
            _=>None,
        }).expect("request host handoffs");
        group.handoffs = ["first", "second"]
            .into_iter()
            .map(|id| BotGroupHandoff {
                request_id: Some(format!("request_{id}")),
                group_version: Some(3),
                sender: BotId::new("alpha"),
                recipient: BotId::new("beta"),
                task_id: format!("task_{id}").into(),
                worker_id: format!("worker_{id}").into(),
                state: BotWorkerState::Running,
                base_commit: Some("abc123".into()),
            })
            .collect();
        group
            .task_usage
            .push(leveler_client_protocol::bot::BotGroupTaskUsage {
                task_id: "task_second".into(),
                budget: Some(leveler_client_protocol::bot::GroupBudgetLimits {
                    max_model_requests: Some(7),
                    ..Default::default()
                }),
                usage: leveler_client_protocol::bot_automation::BotAutomationUsage {
                    requests: 8,
                    input_tokens: 440,
                    cached_input_tokens: 120,
                    output_tokens: 26,
                    ..Default::default()
                },
                workers: 2,
                active_workers: 1,
                handoffs: 1,
                elapsed_secs: 16,
                wall_secs: 16,
                exhausted: true,
                exhausted_dimensions: vec![
                    leveler_client_protocol::bot::GroupBudgetDimension::ModelRequests,
                ],
            });
        apply_response(&mut state, id, BotResponse::Group { group });
        press(&mut state, KeyCode::Down);
        let text = render_text(&mut state, 74, 24);
        for label in [
            "Alpha",
            "Beta",
            "运行中",
            "task_second",
            "worker_second",
            "abc123",
            "8/7",
            "预算耗尽",
            "440",
            "120",
        ] {
            assert!(text.contains(label), "{text}");
        }
        let effects = press(&mut state, KeyCode::Char(key));
        let [Effect::Send(ClientCommand::ManageBots { request, .. })] = effects.as_slice() else {
            panic!("one typed lookup")
        };
        match key {
            't' => assert!(
                matches!(request.as_ref(), BotRequest::TaskGet {bot_ref,task_id} if bot_ref=="alpha" && task_id.as_str()=="task_second")
            ),
            _ => assert!(
                matches!(request.as_ref(), BotRequest::WorkerGet {bot_ref,worker_id} if bot_ref=="alpha" && worker_id.as_str()=="worker_second")
            ),
        }
    }
}

#[test]
fn group_pause_requires_confirmation_and_keeps_roles_and_members() {
    use leveler_client_protocol::bot::BotGroupMode;
    let mut state = fresh_state();
    let mut group = mixed_group(&mut state);
    let refresh = press(&mut state, KeyCode::Char('r'));
    let id = refresh
        .iter()
        .find_map(|e| match e {
            Effect::Send(ClientCommand::ManageBots {
                query_id, request, ..
            }) if matches!(request.as_ref(), BotRequest::GroupList) => Some(query_id.clone()),
            _ => None,
        })
        .unwrap();
    group.mode = BotGroupMode::Leader;
    group.leader = Some(group.members[1].clone());
    group.roles.insert(group.members[0].clone(), "QA".into());
    group
        .sessions
        .insert(group.members[0].clone(), SessionId::new("bot-session-1"));
    apply_response(
        &mut state,
        id,
        BotResponse::Groups {
            groups: vec![group.clone()],
        },
    );
    let detail = render_text(&mut state, 100, 24);
    assert!(
        detail.contains("需要处理") && detail.contains("QA"),
        "{detail}"
    );
    assert!(press(&mut state, KeyCode::Char('p')).is_empty());
    assert!(render_text(&mut state, 80, 20).contains("手动"));
    assert!(press(&mut state, KeyCode::Esc).is_empty());
    assert!(press(&mut state, KeyCode::Char('p')).is_empty());
    let effects = press(&mut state, KeyCode::Char('y'));
    assert!(effects.iter().any(|e| matches!(e,Effect::Send(ClientCommand::ManageBots{request,..})
        if matches!(request.as_ref(), BotRequest::GroupUpdate{group_id, expected_version:4, mode:BotGroupMode::Manual, leader:None, budget:None, members, roles, ..}
        if group_id=="g1" && members==&group.members && roles==&group.roles))));
}

#[test]
fn entering_a_leader_group_selects_the_leader_but_allows_explicit_override() {
    use leveler_client_protocol::bot::BotGroupMode;
    let mut state = fresh_state();
    let mut group = mixed_group(&mut state);
    let refresh = press(&mut state, KeyCode::Char('r'));
    let id = refresh
        .iter()
        .find_map(|e| match e {
            Effect::Send(ClientCommand::ManageBots {
                query_id, request, ..
            }) if matches!(request.as_ref(), BotRequest::GroupList) => Some(query_id.clone()),
            _ => None,
        })
        .unwrap();
    group.mode = BotGroupMode::Leader;
    group.leader = Some(group.members[1].clone());
    apply_response(
        &mut state,
        id,
        BotResponse::Groups {
            groups: vec![group],
        },
    );
    press(&mut state, KeyCode::Up);
    press(&mut state, KeyCode::Down);
    assert_eq!(state.bots.session_selected, 1);
    press(&mut state, KeyCode::Left);
    let effects = press(&mut state, KeyCode::Enter);
    assert!(effects.iter().any(
        |e| matches!(e,Effect::Send(ClientCommand::ManageBots{request,..})
        if matches!(request.as_ref(), BotRequest::GroupOpen{member,..} if member.as_str()=="alpha"))
    ));
}

#[test]
fn narrow_group_view_distinguishes_same_name_recipients() {
    let mut state = fresh_state();
    mixed_group(&mut state);
    for b in &mut state.bots.list {
        b.name = "Review".into();
        b.description = "A long default responsibility that does not fit the row".into();
    }
    let first = render_text(&mut state, 76, 20);
    assert!(first.contains("ID  alpha"), "{first}");
    press(&mut state, KeyCode::Right);
    let next = render_text(&mut state, 76, 20);
    assert!(next.contains("ID  beta"), "{next}");
}

#[test]
fn minimal_create_defaults_are_owned_by_the_host_and_do_not_double_submit() {
    let mut s = fresh_state();
    s.repository = Some("/tmp/workspace-a".into());
    refresh_list(&mut s, vec![]);
    press(&mut s, KeyCode::Char('c'));
    let text = render_text(&mut s, 48, 15);
    assert!(
        text.contains("通用助手") && !text.contains("SOUL") && !text.contains("request_approval"),
        "{text}"
    );
    let effects = press(&mut s, KeyCode::Enter);
    assert!(effects.iter().any(|e|matches!(e, Effect::Send(ClientCommand::ManageBots{request,..})
        if matches!(request.as_ref(), BotRequest::Create{create,..}
            if create.name=="通用助手" && create.description.is_empty() && create.default_workspace.is_none() && create.permission_mode.is_none() && create.soul.is_none()))));
    press(&mut s, KeyCode::Esc);
    assert!(press(&mut s, KeyCode::Enter).is_empty());
}

#[test]
fn bot_edit_roundtrips_the_permission_only_config_through_the_form() {
    let mut s = fresh_state();
    let mut b = bot_view(
        "a",
        "Alpha",
        BotLifecycle::Active,
        true,
        BotRuntimeState::Idle,
    );
    b.config.model = Some(leveler_model::ModelRef::parse("mock/m").unwrap());
    b.config.permission_mode = PermissionProfile::Assisted;
    let original = b.config.clone();
    refresh_list(&mut s, vec![b]);
    press(&mut s, KeyCode::Char('e'));
    let effects = press(&mut s, KeyCode::Enter);
    assert!(effects.iter().any(|e|matches!(e,Effect::Send(ClientCommand::ManageBots{request,..})
        if matches!(request.as_ref(), BotRequest::Update{expected_version:3,update,..} if update.config==original))));
}

#[test]
fn group_settings_bind_leader_role_and_only_requested_budget_dimension() {
    let mut s = fresh_state();
    mixed_group(&mut s);
    press(&mut s, KeyCode::Char('e'));
    press(&mut s, KeyCode::F(2));
    assert!(render_text(&mut s, 72, 19).contains("协作模式"));
    press(&mut s, KeyCode::Char(' '));
    press(&mut s, KeyCode::Char(' '));
    press(&mut s, KeyCode::Down);
    press(&mut s, KeyCode::Char(' '));
    press(&mut s, KeyCode::Down);
    press(&mut s, KeyCode::Char('4'));
    for _ in 0..3 {
        press(&mut s, KeyCode::Down);
    }
    reduce(&mut s, Action::Paste("review".into()));
    let effects = press(&mut s, KeyCode::Enter);
    assert!(effects.iter().any(|e|matches!(e, Effect::Send(ClientCommand::ManageBots{request,..})
        if matches!(request.as_ref(), BotRequest::GroupUpdate{mode:leveler_client_protocol::bot::BotGroupMode::Leader,leader:Some(id),roles,budget:Some(budget),clear_budget:false,expected_version:4,..} if id.as_str()=="alpha" && roles.get(id).is_some_and(|v|v=="review") && budget.max_model_requests==Some(4) && budget.max_duration_secs.is_none() && budget.max_model_tokens.is_none()))));
}

#[test]
fn profile_picker_does_not_change_session_and_full_needs_confirmation() {
    let mut s = fresh_state();
    s.repository = Some("/tmp/workspace-a".into());
    refresh_list(&mut s, vec![]);
    press(&mut s, KeyCode::Char('c'));
    press(&mut s, KeyCode::F(2));
    for _ in 0..5 {
        press(&mut s, KeyCode::Tab);
    }
    assert!(press(&mut s, KeyCode::BackTab).is_empty());
    assert_eq!(s.bots.form.as_ref().unwrap().focus, 4);
    press(&mut s, KeyCode::Char(' '));
    for _ in 0..2 {
        press(&mut s, KeyCode::Down);
    }
    assert!(press(&mut s, KeyCode::Enter).is_empty());
    assert!(render_text(&mut s, 68, 16).contains("跳过沙箱"));
    assert!(press(&mut s, KeyCode::Char('y')).is_empty());
    let effects = press(&mut s, KeyCode::Enter);
    assert!(effects.iter().any(|e|matches!(e,Effect::Send(ClientCommand::ManageBots{request,..})
        if matches!(request.as_ref(), BotRequest::Create{create,..} if create.permission_mode==Some(PermissionProfile::FullAccess)))));
}

#[test]
fn session_history_pins_selected_identity_when_another_chat_arrives() {
    let mut s = fresh_state();
    let mut b = bot_view(
        "a",
        "Alpha",
        BotLifecycle::Active,
        true,
        BotRuntimeState::Idle,
    );
    let mut second = b.sessions[0].clone();
    second.session_id = SessionId::new("second");
    second.title = Some("Release checklist".into());
    b.sessions.push(second);
    refresh_list(&mut s, vec![b.clone()]);
    press(&mut s, KeyCode::Right);
    assert!(render_text(&mut s, 80, 20).contains("Release checklist"));
    let mut incoming = b.sessions[0].clone();
    incoming.session_id = SessionId::new("new");
    b.sessions.insert(0, incoming);
    let query = list_query(&press(&mut s, KeyCode::Char('r'))).unwrap();
    apply_response(&mut s, query, BotResponse::List { bots: vec![b] });
    let effects = press(&mut s, KeyCode::Char('o'));
    assert!(effects.iter().any(|e|matches!(e,Effect::Send(ClientCommand::ManageBots{request,..})
        if matches!(request.as_ref(),BotRequest::OpenChat{session_id:Some(id),..} if id.as_str()=="second"))));
}

#[test]
fn narrow_create_keeps_workspace_tail_and_editor_caret_in_view() {
    let mut s = fresh_state();
    s.repository = Some(format!("/tmp/{}/workspace-a", "nested/".repeat(16)));
    refresh_list(&mut s, vec![]);
    press(&mut s, KeyCode::Char('c'));
    reduce(
        &mut s,
        Action::Paste(format!("{}检查", "长文本".repeat(20))),
    );
    press(&mut s, KeyCode::Left);
    let text = render_text(&mut s, 46, 15);
    assert!(text.contains("无项目") && text.contains("检▏查"), "{text}");
}

#[test]
fn picker_names_the_destination_and_keeps_diagnostics_in_context() {
    let mut s = fresh_state();
    s.composer.replace("/bot-tasks");
    let query = list_query(&press(&mut s, KeyCode::Enter)).unwrap();
    let b = bot_view(
        "bot_alpha",
        "Reviewer",
        BotLifecycle::Active,
        true,
        BotRuntimeState::Idle,
    );
    apply_response(&mut s, query, BotResponse::List { bots: vec![b] });
    let ui = render_text(&mut s, 80, 24);
    assert!(
        ui.contains("选择 Bot · 任务")
            && ui.contains("Reviewer")
            && !ui.contains("SOUL")
            && !ui.contains("bot_alpha"),
        "{ui}"
    );
    press(&mut s, KeyCode::Char('i'));
    let details = render_text(&mut s, 80, 24);
    assert!(
        details.contains("bot_alpha") && details.contains("command"),
        "{details}"
    );
    press(&mut s, KeyCode::Esc);
    assert_eq!(s.active_screen, Screen::Bots);
    press(&mut s, KeyCode::Enter);
    assert_eq!(s.active_screen, Screen::BotTasks);
}

#[test]
fn edit_form_shows_save_and_navigation_keys() {
    let mut s = fresh_state();
    refresh_list(
        &mut s,
        vec![bot_view(
            "bot_alpha",
            "Reviewer",
            BotLifecycle::Active,
            true,
            BotRuntimeState::Idle,
        )],
    );
    press(&mut s, KeyCode::Char('e'));
    let text = render_text(&mut s, 72, 19);
    assert!(
        text.contains("Enter 保存") && text.contains("Tab"),
        "{text}"
    );
}

#[test]
fn confirmations_keep_backtab_away_from_conversation_permissions() {
    let mut s = fresh_state();
    s.bot_tasks.confirm_cancel = true;
    s.bot_workers.confirm_cleanup = true;
    s.bot_automations.confirm_delete = true;
    for screen in [Screen::BotTasks, Screen::BotWorkers, Screen::BotAutomations] {
        s.active_screen = screen;
        let effects = press(&mut s, KeyCode::BackTab);
        assert!(
            !effects
                .iter()
                .any(|e| matches!(e, Effect::Send(ClientCommand::SetPermissionProfile { .. }))),
            "{screen:?}"
        );
    }
}

#[test]
fn late_list_does_not_undo_a_confirmed_edit_or_resurrect_a_deleted_bot() {
    let mut s = fresh_state();
    let old = bot_view(
        "stable",
        "Old",
        BotLifecycle::Active,
        true,
        BotRuntimeState::Idle,
    );
    refresh_list(&mut s, vec![old.clone()]);
    let load = list_query(&press(&mut s, KeyCode::Char('r'))).unwrap();
    press(&mut s, KeyCode::Char('e'));
    reduce(&mut s, Action::Paste(" name".into()));
    press(&mut s, KeyCode::Enter);
    let save = s.bots.action_query.clone().unwrap();
    let mut updated = old.clone();
    updated.name = "Old name".into();
    updated.config_version += 1;
    apply_response(
        &mut s,
        save,
        BotResponse::Bot {
            bot: Box::new(updated.clone()),
        },
    );
    apply_response(&mut s, load, BotResponse::List { bots: vec![old] });
    assert_eq!(s.bots.list[0].name, "Old name");
    let load = list_query(&press(&mut s, KeyCode::Char('r'))).unwrap();
    press(&mut s, KeyCode::Char('d'));
    press(&mut s, KeyCode::Char('y'));
    let deletion = s.bots.action_query.clone().unwrap();
    apply_response(
        &mut s,
        deletion,
        BotResponse::Deleted {
            bot_id: updated.id.clone(),
        },
    );
    apply_response(
        &mut s,
        load,
        BotResponse::List {
            bots: vec![updated],
        },
    );
    assert!(s.bots.list.is_empty());
}

#[test]
fn one_sentence_preview_and_saved_name_have_the_same_word_boundaries() {
    let mut s = fresh_state();
    s.locale = leveler_tui::Locale::En;
    s.repository = Some("/tmp/workspace-a".into());
    refresh_list(&mut s, vec![]);
    press(&mut s, KeyCode::Char('c'));
    let description = "Review documentation and track deliverables";
    reduce(&mut s, Action::Paste(description.into()));
    let text = render_text(&mut s, 80, 22);
    assert!(
        text.contains("Name  Review documentation and track ") && text.contains("Create Bot"),
        "{text}"
    );
    let effects = press(&mut s, KeyCode::Enter);
    assert!(effects.iter().any(|e|matches!(e,Effect::Send(ClientCommand::ManageBots{request,..})
        if matches!(request.as_ref(),BotRequest::Create{create,..} if create.name=="Review documentation and track" && create.description==description && create.model.is_none()))));
}

#[test]
fn narrow_picker_keeps_whole_status_words_and_does_not_echo_the_name() {
    let mut s = fresh_state();
    s.locale = leveler_tui::Locale::En;
    s.composer.replace("/bot-tasks");
    let query = list_query(&press(&mut s, KeyCode::Enter)).unwrap();
    let mut bot = bot_view(
        "reader",
        "Desktop reader",
        BotLifecycle::Active,
        true,
        BotRuntimeState::Idle,
    );
    bot.description = bot.name.clone();
    bot.pending.clear();
    bot.attention = Some(vec![]);
    let mut busy = bot.clone();
    busy.name = "A much longer name with a specific responsibility".into();
    busy.description = "Other work".into();
    busy.id = BotId::new("busy");
    busy.runtime_state = BotRuntimeState::Running;
    apply_response(
        &mut s,
        query,
        BotResponse::List {
            bots: vec![bot, busy],
        },
    );
    let text = render_text(&mut s, 80, 24);
    assert!(
        text.contains("Desktop reader  active")
            && !text.contains("  idl ")
            && text.contains("running"),
        "{text}"
    );
    assert_eq!(text.matches("Desktop reader").count(), 2, "{text}");
}

#[test]
fn unified_navigation_search_type_and_create_choose_typed_objects() {
    let mut s = fresh_state();
    mixed_group(&mut s);
    press(&mut s, KeyCode::Char('N'));
    let menu = render_text(&mut s, 80, 22);
    assert!(
        menu.contains("新建 Bot") && menu.contains("创建群组"),
        "{menu}"
    );
    press(&mut s, KeyCode::Down);
    press(&mut s, KeyCode::Enter);
    assert!(render_text(&mut s, 80, 22).contains("新建群组"));
    press(&mut s, KeyCode::Esc);
    press(&mut s, KeyCode::Char('/'));
    reduce(&mut s, Action::Paste("Rele".into()));
    press(&mut s, KeyCode::Enter);
    render_text(&mut s, 80, 22);
    assert_eq!(s.screen_rows.len(), 1);
    assert_eq!(s.screen_rows[0].1, "g1");
    press(&mut s, KeyCode::Esc);
    press(&mut s, KeyCode::Char('f'));
    render_text(&mut s, 80, 22);
    assert_eq!(s.screen_rows.len(), 2);
    press(&mut s, KeyCode::Char('f'));
    render_text(&mut s, 80, 22);
    assert_eq!(s.screen_rows.len(), 1);
    let effects = press(&mut s, KeyCode::Enter);
    assert!(effects.iter().any(|e|matches!(e, Effect::Send(ClientCommand::ManageBots{request,..}) if matches!(request.as_ref(), BotRequest::GroupOpen{group_id,..} if group_id=="g1"))));
}

#[test]
fn bot_status_refresh_does_not_reorder_mixed_rows() {
    let mut s = fresh_state();
    mixed_group(&mut s);
    let order = s
        .screen_rows
        .iter()
        .map(|(_, id)| id.clone())
        .collect::<Vec<_>>();
    let query = list_query(&press(&mut s, KeyCode::Char('r'))).unwrap();
    let mut bots = s.bots.list.clone();
    bots[1].updated_at = "2027-01-02T00:00:00Z".into();
    bots.reverse();
    apply_response(&mut s, query, BotResponse::List { bots });
    render_text(&mut s, 80, 22);
    assert_eq!(
        s.screen_rows
            .iter()
            .map(|(_, id)| id.clone())
            .collect::<Vec<_>>(),
        order
    );
    assert_eq!(s.screen_rows[s.bots.selected].1, "g1");
}

#[test]
fn needs_you_counts_only_host_keys_and_routes_group_member_to_owner_task() {
    let mut s = fresh_state();
    mixed_group(&mut s);
    let mut bots = s.bots.list.clone();
    let item = &mut bots[0].attention.as_mut().unwrap()[0];
    item.kind = BotAttentionKind::Review;
    item.group_id = Some("g1".into());
    item.member_id = Some("beta".into());
    item.task_id = Some("task-42".into());
    item.task_title = Some("Final check".into());
    item.session_id = None;
    let duplicate = item.clone();
    bots[0].attention.as_mut().unwrap().push(duplicate);
    bots[1].attention = Some(vec![]);
    let query = list_query(&press(&mut s, KeyCode::Char('r'))).unwrap();
    apply_response(&mut s, query, BotResponse::List { bots });
    let text = render_text(&mut s, 95, 26);
    assert!(
        text.contains("待我处理 1")
            && text
                .lines()
                .any(|l| l.contains("Release") && l.contains("[1!]"))
            && text.matches("[1!]").count() == 1,
        "{text}"
    );
    press(&mut s, KeyCode::Char('I'));
    let text = render_text(&mut s, 85, 22);
    assert!(
        text.contains("Release")
            && text.contains("Beta")
            && text.contains("Final check")
            && !text.contains("task-42"),
        "{text}"
    );
    let effects = press(&mut s, KeyCode::Enter);
    assert!(effects.iter().any(|e|matches!(e,Effect::Send(ClientCommand::ManageBots{request,..}) if matches!(request.as_ref(),BotRequest::TaskGet{bot_ref,task_id} if bot_ref=="alpha" && task_id.as_str()=="task-42"))));
}

#[test]
fn resolved_or_unknown_attention_cannot_reopen_a_stale_approval() {
    let mut s = fresh_state();
    let mut bot = bot_view(
        "a",
        "Alpha",
        BotLifecycle::Active,
        true,
        BotRuntimeState::NeedsUser,
    );
    refresh_list(&mut s, vec![bot.clone()]);
    press(&mut s, KeyCode::Char('I'));
    assert!(render_text(&mut s, 80, 22).contains("查看审批"));
    s.runtime_connected = false;
    assert!(press(&mut s, KeyCode::Enter).is_empty());
    assert!(render_text(&mut s, 80, 22).contains("断开"));
    s.runtime_connected = true;
    for projection in [None, Some(vec![])] {
        bot.attention = projection;
        let query = list_query(&press(&mut s, KeyCode::Char('r'))).unwrap();
        apply_response(
            &mut s,
            query,
            BotResponse::List {
                bots: vec![bot.clone()],
            },
        );
        let text = render_text(&mut s, 80, 22);
        assert!(
            !text.contains("待我处理 0") && !text.contains("Review access"),
            "{text}"
        );
        assert_eq!(
            text.contains("暂无待处理事项"),
            bot.attention.is_some(),
            "{text}"
        );
        assert!(press(&mut s, KeyCode::Enter).is_empty());
    }
}

#[test]
fn search_that_hides_the_last_bot_does_not_open_it_and_total_remains_global() {
    let mut s = fresh_state();
    let bot = bot_view(
        "a",
        "Alpha",
        BotLifecycle::Active,
        true,
        BotRuntimeState::Idle,
    );
    refresh_list(&mut s, vec![bot]);
    press(&mut s, KeyCode::Char('/'));
    reduce(&mut s, Action::Paste("No matches".into()));
    press(&mut s, KeyCode::Enter);
    let text = render_text(&mut s, 80, 22);
    assert!(
        s.screen_rows.is_empty() && text.contains("待我处理 1"),
        "{text}"
    );
    assert!(press(&mut s, KeyCode::Enter).is_empty());
    press(&mut s, KeyCode::Char('I'));
    assert!(render_text(&mut s, 80, 22).contains("Alpha"));
}

#[test]
fn inbox_retains_the_selected_key_and_ignores_an_unavailable_projection() {
    let mut s = fresh_state();
    let mut a = bot_view(
        "a",
        "Alpha",
        BotLifecycle::Active,
        true,
        BotRuntimeState::Idle,
    );
    let mut b = bot_view(
        "b",
        "Beta",
        BotLifecycle::Active,
        true,
        BotRuntimeState::Idle,
    );
    let mut hidden = bot_view(
        "hidden",
        "Other",
        BotLifecycle::Paused,
        false,
        BotRuntimeState::Unknown,
    );
    hidden.attention = a.attention.clone();
    hidden.attention.as_mut().unwrap()[0].key = "other".into();
    let entry = &mut b.attention.as_mut().unwrap()[0];
    entry.kind = BotAttentionKind::Clarification;
    entry.session_id = Some(SessionId::new("question"));
    refresh_list(&mut s, vec![a.clone(), b.clone(), hidden]);
    press(&mut s, KeyCode::Char('I'));
    let text = render_text(&mut s, 80, 22);
    assert!(
        text.contains("待我处理 3") && text.contains("Other"),
        "{text}"
    );
    press(&mut s, KeyCode::Down);
    a.attention = None;
    let query = list_query(&press(&mut s, KeyCode::Char('r'))).unwrap();
    apply_response(&mut s, query, BotResponse::List { bots: vec![b, a] });
    assert!(render_text(&mut s, 80, 22).contains("回答问题"));
    let effects = press(&mut s, KeyCode::Enter);
    assert!(
        matches!(effects.as_slice(),[Effect::Send(ClientCommand::OpenSessionFor{session_id,..})] if session_id.as_str()=="question")
    );
}

#[test]
fn only_projected_items_are_actionable_in_the_bot_detail_and_empty_inbox() {
    let mut s = fresh_state();
    let mut b = bot_view(
        "a",
        "Alpha",
        BotLifecycle::Active,
        true,
        BotRuntimeState::Idle,
    );
    b.attention = Some(vec![]);
    refresh_list(&mut s, vec![b.clone()]);
    let text = render_text(&mut s, 104, 30);
    assert!(
        !text.contains("Run a risky command") && !text.contains("待我处理 0"),
        "{text}"
    );
    press(&mut s, KeyCode::Char('I'));
    assert!(render_text(&mut s, 104, 30).contains("暂无待处理事项"));
    let query = list_query(&press(&mut s, KeyCode::Char('r'))).unwrap();
    b.attention = bot_view(
        "a",
        "Alpha",
        BotLifecycle::Active,
        true,
        BotRuntimeState::NeedsUser,
    )
    .attention;
    apply_response(&mut s, query, BotResponse::List { bots: vec![b] });
    let text = render_text(&mut s, 104, 30);
    assert!(
        text.contains("查看审批") && text.contains("Review access"),
        "{text}"
    );
}

#[test]
fn inbox_disambiguates_same_named_bots_groups_and_delegates_at_eighty_columns() {
    let mut s = fresh_state();
    let group = mixed_group(&mut s);
    let requests = press(&mut s, KeyCode::Char('r'));
    let list = list_query(&requests).unwrap();
    let groups = requests
        .iter()
        .find_map(|e| match e {
            Effect::Send(ClientCommand::ManageBots {
                query_id, request, ..
            }) if matches!(request.as_ref(), BotRequest::GroupList) => Some(query_id.clone()),
            _ => None,
        })
        .unwrap();
    let mut bots = vec![];
    let mut teams = vec![];
    for (i, marker) in ["101112", "212223"].into_iter().enumerate() {
        let id = format!("bot_55110000-0000-0000-0000-000000{marker}");
        let mut bot = bot_view(
            &id,
            "A very long shared display name for review teams",
            BotLifecycle::Active,
            true,
            BotRuntimeState::NeedsUser,
        );
        let mut g = group.clone();
        g.name = "A very long shared group name for all review teams".into();
        g.id = format!(
            "group_55220000-0000-0000-0000-000000{}",
            if i == 0 { "313233" } else { "414243" }
        );
        let mut item = bot.attention.as_ref().unwrap()[0].clone();
        item.key = format!("group-item-{i}");
        item.group_id = Some(g.id.clone());
        item.member_id = Some(id.clone());
        bot.attention.as_mut().unwrap().push(item);
        bots.push(bot);
        teams.push(g);
    }
    apply_response(&mut s, list, BotResponse::List { bots });
    apply_response(&mut s, groups, BotResponse::Groups { groups: teams });
    press(&mut s, KeyCode::Char('I'));
    let text = render_text(&mut s, 80, 24);
    assert!(
        !text.contains("55110000") && !text.contains("55220000"),
        "{text}"
    );
    for (owner, member) in [("313233", "101112"), ("414243", "212223")] {
        assert_eq!(text.matches(member).count(), 2, "{text}");
        assert!(
            text.lines()
                .any(|l| l.contains(owner) && l.contains(member)),
            "{text}"
        );
    }
}

#[test]
fn attention_preview_and_inbox_hide_technical_payloads_without_changing_the_route() {
    let mut s = fresh_state();
    let uuid = "81121917-cf18-49ad-baae-d300e4b37dd3";
    let mut bot = bot_view(
        "a",
        "Member",
        BotLifecycle::Active,
        true,
        BotRuntimeState::NeedsUser,
    );
    let item = &mut bot.attention.as_mut().unwrap()[0];
    item.summary = r#"{"actor_id":"private"}"#.into();
    item.worker_title = Some(format!("bworker_{uuid}"));
    item.task_title = Some("Validate changes".into());
    item.session_id = Some(SessionId::new(uuid));
    let mut question = item.clone();
    question.kind = BotAttentionKind::Clarification;
    question.key = "second".into();
    question.summary = format!("session {uuid} please review");
    question.task_title = Some(r#"{"event":"internal"}"#.into());
    question.worker_title = Some("Review changes".into());
    bot.attention.as_mut().unwrap().push(question);
    refresh_list(&mut s, vec![bot]);
    let preview = render_text(&mut s, 158, 32);
    press(&mut s, KeyCode::Char('I'));
    let first = render_text(&mut s, 158, 32);
    press(&mut s, KeyCode::Down);
    let second = render_text(&mut s, 158, 32);
    for text in [&preview, &first, &second] {
        for hidden in ["81121917", "actor_id", "private", "bworker_", "internal"] {
            assert!(!text.contains(hidden), "leaked {hidden}");
        }
    }
    assert!(first.contains("Validate changes") && second.contains("Review changes"));
    let effects = press(&mut s, KeyCode::Enter);
    assert!(
        matches!(effects.as_slice(),[Effect::Send(ClientCommand::OpenSessionFor{session_id,..})] if session_id.as_str()==uuid)
    );
}

#[test]
fn session_history_keeps_the_selected_store_when_ids_and_titles_collide() {
    use leveler_client_protocol::bot::BotSessionPlacement;
    let mut state = fresh_state();
    let mut bot = bot_view(
        "a",
        "Alpha",
        BotLifecycle::Active,
        true,
        BotRuntimeState::Idle,
    );
    let mut other = bot.sessions[0].clone();
    other.source_id = "different-source".into();
    other.workspace = Some("/tmp/workspace-b".into());
    bot.sessions.push(other);
    refresh_list(&mut state, vec![bot.clone()]);
    press(&mut state, KeyCode::Right);
    let query = list_query(&press(&mut state, KeyCode::Char('r'))).unwrap();
    apply_response(&mut state, query, BotResponse::List { bots: vec![bot] });
    let view = render_text(&mut state, 140, 42);
    assert!(view.contains("workspace-b"), "{view}");
    let effects = press(&mut state, KeyCode::Char('o'));
    assert!(effects.iter().any(|effect| matches!(effect,
        Effect::Send(ClientCommand::ManageBots{request,..})
            if matches!(request.as_ref(), BotRequest::OpenChat{
                session_id:Some(id),
                placement:BotSessionPlacement::Project{path},..
            } if id.as_str()=="bot-session-1" && path=="/tmp/workspace-b")
    )));
}

#[test]
fn pending_action_opens_the_selected_store_before_switching_to_a_reused_session_id() {
    use leveler_client_protocol::bot::BotSessionPlacement;
    let mut state = fresh_state();
    let mut bot = bot_view(
        "a",
        "Alpha",
        BotLifecycle::Active,
        true,
        BotRuntimeState::NeedsUser,
    );
    let mut other = bot.sessions[0].clone();
    other.source_id = "different-source".into();
    other.workspace = Some("/tmp/workspace-b".into());
    let waiting = &mut bot.attention.as_mut().unwrap()[0];
    waiting.source_id = Some(other.source_id.clone());
    waiting.workspace = other.workspace.clone();
    bot.sessions.push(other);
    refresh_list(&mut state, vec![bot]);
    let effects = press(&mut state, KeyCode::Char('!'));
    assert!(effects.iter().any(|effect|matches!(effect,
        Effect::Send(ClientCommand::ManageBots{request,..})
            if matches!(request.as_ref(),BotRequest::OpenChat{
                session_id:Some(id),placement:BotSessionPlacement::Project{path},new_session:false,..
            } if id.as_str()=="bot-session-1" && path=="/tmp/workspace-b")
    )));
    assert_eq!(
        state.bots.list[0].pending[0].state,
        BotInteractionState::Pending
    );
}

#[test]
fn pending_managed_namesake_reopens_the_existing_chat_without_creating_a_directory() {
    use leveler_client_protocol::bot::{BotSessionPlacement, BotWorkspaceKind};
    let mut state = fresh_state();
    let mut bot = bot_view(
        "a",
        "Alpha",
        BotLifecycle::Active,
        true,
        BotRuntimeState::NeedsUser,
    );
    let mut managed = bot.sessions[0].clone();
    managed.source_id = "managed-store".into();
    managed.workspace = None;
    managed.workspace_kind = BotWorkspaceKind::Managed;
    let waiting = &mut bot.attention.as_mut().unwrap()[0];
    waiting.source_id = Some(managed.source_id.clone());
    waiting.workspace = None;
    waiting.workspace_kind = Some(BotWorkspaceKind::Managed);
    bot.sessions.push(managed);
    refresh_list(&mut state, vec![bot]);
    let effects = press(&mut state, KeyCode::Char('!'));
    assert!(effects.iter().any(|effect| matches!(effect,
        Effect::Send(ClientCommand::ManageBots{request,..})
            if matches!(request.as_ref(),BotRequest::OpenChat{
                session_id:Some(id),placement:BotSessionPlacement::Default,new_session:false,..
            } if id.as_str()=="bot-session-1")
    )));
    assert_eq!(
        state.bots.list[0].pending[0].state,
        BotInteractionState::Pending
    );
}
