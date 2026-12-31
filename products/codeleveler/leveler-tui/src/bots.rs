//! `/bots` — persistent Bot management and `/bot <name>` entry into a Bot
//! conversation. The page is a projection over `ManageBots`; it owns no Bot
//! data, never writes SOUL directly and never fabricates Runtime state.

use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Wrap};
use unicode_width::UnicodeWidthStr;

use leveler_client_protocol::bot::{
    BotCreate, BotInteractionState, BotLifecycle, BotRequest, BotResponse, BotRuntimeState,
    BotSessionPlacement, BotUpdate, BotView, BotWorkspaceKind,
};
use leveler_client_protocol::settings::UiSettingsSnapshot;
use leveler_client_protocol::{ClientCommand, CommandId, PermissionProfile, SessionId};

use crate::action::Effect;
use crate::presentation::path::fit_path;
use crate::screen::Screen;
use crate::state::{AppState, Notification};

mod attention;
mod group;
mod navigation;
use group::{GroupState, Row};

const REFRESH_INTERVAL: Duration = Duration::from_secs(2);

#[derive(Debug, Clone)]
pub struct SoulEdit {
    pub bot_id: String,
    pub expected_version: u64,
    pub expected_sha256: String,
}

mod form;
pub use form::BotForm;
pub(crate) use form::{insert_text, permission_label};

/// Route one QuerySettings answer to the Bot form's own query latch. It only
/// refreshes the projection an open form is waiting for, and never touches the
/// `/settings` page state, the active screen or the session.
pub(crate) fn apply_settings_loaded(
    state: &mut AppState,
    query_id: &CommandId,
    snapshot: &UiSettingsSnapshot,
) {
    form::apply_settings_loaded(state, query_id, snapshot);
}

/// Drop the form's capability query projection when the form closes.
fn clear_form_settings(state: &mut AppState) {
    state.bots.form_settings_query = None;
    state.bots.form_settings = None;
}

#[derive(Debug, Clone)]
pub enum PlacementChoice {
    FollowContext,
    NoProject,
    Project(String),
    EnterPath,
}

#[derive(Debug, Clone)]
pub struct ProjectPicker {
    pub choices: Vec<PlacementChoice>,
    pub selected: usize,
    /// `Some` while editing a manual directory path.
    pub input: Option<String>,
}

#[derive(Debug, Clone)]
pub enum ConversationChoice {
    NewContext,
    Existing { id: String, label: String },
}

#[derive(Debug, Clone)]
pub struct ConversationPicker {
    pub choices: Vec<ConversationChoice>,
    pub selected: usize,
}

#[derive(Debug, Default)]
pub struct BotsState {
    pub list: Vec<BotView>,
    destination: Option<Screen>,
    pub(crate) details: Option<usize>,
    created: Option<String>,
    groups: GroupState,
    nav: navigation::Navigation,
    inbox: Option<attention::Inbox>,
    stale: bool,
    pub selected: usize,
    pub session_selected: usize,
    pub form: Option<BotForm>,
    /// Correlation id of the single Thinking capability query an open Bot form
    /// owes. `None` once answered or when the form is closed.
    pub(crate) form_settings_query: Option<CommandId>,
    /// Settings projection answered for the open Bot form. Cleared with it.
    pub(crate) form_settings: Option<UiSettingsSnapshot>,
    pub confirm_delete: Option<String>,
    pub list_query: Option<CommandId>,
    pub chat_query: Option<CommandId>,
    pub action_query: Option<CommandId>,
    pub pending_open: Option<SessionId>,
    /// Application-level placement override chosen with `/bot project ...`.
    /// `None` follows the current session context (repository or projectless).
    pub placement: Option<BotSessionPlacement>,
    pub project_picker: Option<ProjectPicker>,
    pub conversation_picker: Option<ConversationPicker>,
    /// GroupConversation selected with `/bot conversation <id>`; `None` lets
    /// `GroupOpen` resolve a new/default conversation in the current context.
    pub conversation: Option<String>,
    pub soul_edit: Option<SoulEdit>,
    pub notice: Option<String>,
    pub error: Option<String>,
    pub last_refresh: Option<Instant>,
}

impl BotsState {
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    pub(crate) fn inbox_open(&self) -> bool {
        self.inbox.is_some()
    }
    pub(crate) fn attention_badge(&self, state: &AppState) -> Option<String> {
        attention::badge(state)
    }
    pub(crate) fn choosing(&self) -> bool {
        self.destination.is_some()
    }
    pub(crate) fn picker_title(&self, state: &AppState) -> Option<&'static str> {
        Some(match self.destination? {
            Screen::BotTasks => tr(state, "Choose Bot · Tasks", "选择 Bot · 任务"),
            Screen::BotWorkers => tr(state, "Choose Bot · Workers", "选择 Bot · Worker"),
            Screen::BotAutomations => tr(state, "Choose Bot · Automations", "选择 Bot · 自动化"),
            _ => return None,
        })
    }
    pub(crate) fn form_hint(&self, state: &AppState) -> &'static str {
        form::hint(state)
    }
    fn selected_bot(&self) -> Option<&BotView> {
        match self.row(self.selected) {
            Row::Bot(index) => self.list.get(index),
            Row::Group(_) => None,
        }
    }
}

fn tr(state: &AppState, en: &'static str, zh: &'static str) -> &'static str {
    if state.locale == crate::i18n::Locale::Zh {
        zh
    } else {
        en
    }
}

/// Explicit execution context of the Runtime this TUI is attached to. Bot
/// defaults never choose the context of an opened conversation.
pub(crate) fn host_placement(state: &AppState) -> BotSessionPlacement {
    if let Some(placement) = &state.bots.placement {
        return placement.clone();
    }
    state
        .repository
        .as_deref()
        .filter(|path| !path.is_empty())
        .map(|path| BotSessionPlacement::Project {
            path: path.to_owned(),
        })
        .unwrap_or(BotSessionPlacement::Projectless)
}

pub(crate) fn list_effect(state: &mut AppState) -> Effect {
    let query_id = CommandId::generate();
    state.bots.list_query = Some(query_id.clone());
    Effect::Send(ClientCommand::ManageBots {
        requester_session_id: state.session_id.clone(),
        query_id,
        request: Box::new(BotRequest::List),
    })
}

fn action_effect(state: &mut AppState, request: BotRequest) -> Effect {
    let query_id = CommandId::generate();
    state.bots.action_query = Some(query_id.clone());
    Effect::Send(ClientCommand::ManageBots {
        requester_session_id: state.session_id.clone(),
        query_id,
        request: Box::new(request),
    })
}

fn chat_effect(state: &mut AppState, request: BotRequest) -> Effect {
    let query_id = CommandId::generate();
    state.bots.chat_query = Some(query_id.clone());
    Effect::Send(ClientCommand::ManageBots {
        requester_session_id: state.session_id.clone(),
        query_id,
        request: Box::new(request),
    })
}

pub(crate) fn open_picker(state: &mut AppState, destination: Screen) -> Vec<Effect> {
    let effects = open(state);
    state.bots.destination = Some(destination);
    clamp_selection(state);
    effects
}

pub fn open(state: &mut AppState) -> Vec<Effect> {
    state.bots.destination = None;
    state.bots.details = None;
    if state.active_screen == Screen::Bots {
        state.active_screen = Screen::Conversation;
        state.screen_scroll = 0;
        return Vec::new();
    }
    state.bots.form = None;
    clear_form_settings(state);
    state.bots.groups.dialog = None;
    state.bots.inbox = None;
    state.bots.stale = true;
    state.bots.nav = Default::default();
    state.bots.groups.order.clear();
    state.bots.reorder();
    state.bots.confirm_delete = None;
    state.bots.error = None;
    state.bots.notice = None;
    state.active_screen = Screen::Bots;
    state.screen_scroll = 0;
    state.bots.last_refresh = Some(Instant::now());
    list_effects(state)
}

/// `/bot <name-or-id>`: enter the Bot's Home conversation. Duplicate names
/// are rejected by the host with the candidate ids, never chosen randomly.
pub fn slash_bot(state: &mut AppState, command: &str) -> Vec<Effect> {
    let rest = command
        .split_once(char::is_whitespace)
        .map(|(_, rest)| rest.trim())
        .unwrap_or("");
    let (head, tail) = rest
        .split_once(char::is_whitespace)
        .map(|(head, tail)| (head, tail.trim()))
        .unwrap_or((rest, ""));
    if head == "project" {
        state.bots.conversation = None;
        if tail.is_empty() || matches!(tail, "default" | "clear" | "off" | "current") {
            state.bots.placement = None;
            state.bots.notice = Some(
                tr(
                    state,
                    "Bot placement follows the current session context",
                    "Bot 执行位置跟随当前会话上下文",
                )
                .to_owned(),
            );
        } else if matches!(tail, "no-project" | "projectless") {
            state.bots.placement = Some(BotSessionPlacement::Projectless);
            state.bots.notice =
                Some(tr(state, "Bot placement: No project", "Bot 执行位置：无项目").to_owned());
        } else {
            let path = std::path::Path::new(tail);
            match std::fs::canonicalize(path) {
                Ok(canonical) if canonical.is_dir() => {
                    state.bots.placement = Some(BotSessionPlacement::Project {
                        path: canonical.to_string_lossy().into_owned(),
                    });
                    state.bots.notice = Some(
                        tr(state, "Bot placement: project ", "Bot 执行位置：项目 ").to_owned()
                            + &canonical.to_string_lossy(),
                    );
                }
                _ => {
                    state.notification = Some(Notification {
                        level: leveler_client_protocol::NotificationLevel::Warning,
                        message: tr(state, "Project directory is unavailable", "项目目录不可用")
                            .to_owned(),
                    });
                }
            }
        }
        return Vec::new();
    }
    if head == "conversation" {
        if tail.is_empty() || matches!(tail, "none" | "clear" | "new") {
            state.bots.conversation = None;
            state.bots.notice = Some(
                tr(
                    state,
                    "Group conversation: next/new in context",
                    "群聊会话：按当前上下文新建/继续",
                )
                .to_owned(),
            );
        } else {
            state.bots.conversation = Some(tail.to_owned());
            state.bots.notice =
                Some(tr(state, "Group conversation: ", "群聊会话：").to_owned() + tail);
        }
        return Vec::new();
    }
    let bot_ref = rest;
    if bot_ref.is_empty() {
        return open(state);
    }
    if state.bots.chat_query.is_some() {
        state.notification = Some(Notification {
            level: leveler_client_protocol::NotificationLevel::Warning,
            message: tr(
                state,
                "Opening a Bot conversation is already in flight",
                "已有 Bot 会话打开请求在途",
            )
            .to_owned(),
        });
        return Vec::new();
    }
    state.bots.error = None;
    vec![chat_effect(
        state,
        BotRequest::OpenChat {
            bot_ref: bot_ref.to_owned(),
            session_id: None,
            new_session: false,
            placement: host_placement(state),
            request_id: Some(CommandId::generate()),
        },
    )]
}

fn upsert_bot(state: &mut AppState, bot: BotView) {
    if let Some(existing) = state
        .bots
        .list
        .iter_mut()
        .find(|existing| existing.id == bot.id)
    {
        *existing = bot;
    } else {
        state.bots.list.push(bot);
    }
}

fn select_by_id(state: &mut AppState, id: &str) {
    if let Some(index) = (0..state.bots.len()).find(|&i| state.bots.row_id(i) == Some(id)) {
        state.bots.selected = index;
    }
}

fn clamp_selection(state: &mut AppState) {
    if state.bots.len() == 0 {
        state.bots.selected = 0;
        state.bots.session_selected = 0;
        return;
    }
    state.bots.selected = state.bots.selected.min(state.bots.len() - 1);
    let sessions = state.bots.session_count();
    state.bots.session_selected = state.bots.session_selected.min(sessions.saturating_sub(1));
}

pub fn apply_response(
    state: &mut AppState,
    requester_session_id: &SessionId,
    query_id: &CommandId,
    response: BotResponse,
) {
    let ours = state.bots.list_query.as_ref() == Some(query_id)
        || state.bots.groups.query.as_ref() == Some(query_id)
        || state.bots.chat_query.as_ref() == Some(query_id)
        || state.bots.action_query.as_ref() == Some(query_id);
    if !ours {
        return;
    }
    if requester_session_id != &state.session_id
        && (state.bots.chat_query.as_ref() != Some(query_id) || state.bots.groups.opening.is_some())
    {
        state.bots.clear_group_request(query_id);
        // The requester session switched while a page query was in flight.
        if state.bots.list_query.as_ref() == Some(query_id) {
            state.bots.list_query = None;
        }
        if state.bots.action_query.as_ref() == Some(query_id) {
            state.bots.action_query = None;
        }
        return;
    }
    match response {
        BotResponse::Groups { groups } if state.bots.groups.query.as_ref() == Some(query_id) => {
            group::apply_list(state, groups);
        }
        BotResponse::Group { group } => {
            group::apply(state, query_id, group);
        }
        BotResponse::List { bots } => {
            let selected_id = state.bots.row_id(state.bots.selected).map(str::to_owned);
            let selected_session = state
                .bots
                .selected_bot()
                .and_then(|bot| bot.sessions.get(state.bots.session_selected))
                .map(|session| (session.source_id.clone(), session.session_id.clone()));
            state.bots.list = bots;
            state.bots.stale = false;
            state.bots.reorder();
            attention::refreshed(&mut state.bots);
            if let Some(id) = selected_id {
                select_by_id(state, &id);
            }
            if let Some((source_id, session_id)) = selected_session {
                state.bots.session_selected = state
                    .bots
                    .selected_bot()
                    .and_then(|bot| {
                        bot.sessions
                            .iter()
                            .position(|s| s.session_id == session_id && s.source_id == source_id)
                    })
                    .unwrap_or_default();
            }
            clamp_selection(state);
            state.bots.list_query = None;
            state.bots.error = None;
            state.bots.last_refresh = Some(Instant::now());
        }
        BotResponse::Bot { bot } => {
            let was_create = state
                .bots
                .form
                .as_ref()
                .is_some_and(|form| form.editing.is_none());
            let id = bot.id.to_string();
            let name = bot.name.clone();
            upsert_bot(state, *bot);
            if was_create {
                state.bots.nav = Default::default();
            }
            state.bots.reorder();
            select_by_id(state, &id);
            clamp_selection(state);
            state.bots.action_query = None;
            state.bots.form = None;
            clear_form_settings(state);
            state.bots.list_query = None;
            state.bots.confirm_delete = None;
            state.bots.error = None;
            if was_create && state.active_screen == Screen::Bots {
                state.bots.created = Some(id.clone());
            }
            state.bots.notice = Some(if was_create {
                format!("{} {name}", tr(state, "Created Bot", "已创建 Bot"))
            } else {
                format!("{} {name}", tr(state, "Updated Bot", "已更新 Bot"))
            });
        }
        BotResponse::Chat {
            bot_id,
            session_id,
            created,
            bot,
        } => {
            let name = bot.name.clone();
            upsert_bot(state, *bot);
            state.bots.reorder();
            select_by_id(state, bot_id.as_str());
            clamp_selection(state);
            state.bots.chat_query = None;
            state.bots.error = None;
            state.bots.notice = Some(if created {
                format!(
                    "{} {name}",
                    tr(state, "Started new conversation with", "已新建对话:")
                )
            } else {
                format!("{} {name}", tr(state, "Opened Bot", "已进入 Bot"))
            });
            state.bots.pending_open = Some(session_id);
            state.active_screen = Screen::Conversation;
            state.screen_scroll = 0;
        }
        BotResponse::Deleted { bot_id } => {
            state.bots.list_query = None;
            state
                .bots
                .list
                .retain(|bot| bot.id.as_str() != bot_id.as_str());
            state.bots.reorder();
            clamp_selection(state);
            state.bots.action_query = None;
            state.bots.confirm_delete = None;
            state.bots.error = None;
            state.bots.notice = Some(format!(
                "{} {}",
                tr(state, "Deleted Bot", "已删除 Bot"),
                bot_id
            ));
        }
        BotResponse::Memory { result, .. } => {
            state.bots.action_query = None;
            if result.ok {
                state.bots.error = None;
                state.bots.notice = Some(result.message);
            } else {
                state.bots.error = Some(result.message);
            }
        }
        BotResponse::Error {
            message,
            candidates,
            ..
        } => {
            // The notice is one physical row: keep the host's compact message
            // (which already names candidate ids for ambiguity). The full
            // candidate table stays on the page and for CLI/JSON callers.
            let notice = message.clone();
            if state.bots.list_query.as_ref() == Some(query_id) {
                state.bots.stale = true;
            }
            state.bots.clear_group_request(query_id);
            let mut text = message;
            for candidate in candidates {
                text.push_str(&format!(
                    "\n  {} · {} · {}",
                    candidate.id,
                    candidate.name,
                    candidate.lifecycle.as_str()
                ));
            }
            if state.bots.list_query.as_ref() == Some(query_id) {
                state.bots.list_query = None;
            }
            if state.bots.chat_query.as_ref() == Some(query_id) {
                state.bots.chat_query = None;
            }
            if state.bots.action_query.as_ref() == Some(query_id) {
                state.bots.action_query = None;
                if let Some(form) = state.bots.form.as_mut() {
                    form.submitting = false;
                    form.error = Some(text.clone());
                }
            }
            state.bots.error = Some(text);
            state.notification = Some(Notification {
                level: leveler_client_protocol::NotificationLevel::Warning,
                message: notice,
            });
        }
        BotResponse::Groups { .. }
        | BotResponse::Task { .. }
        | BotResponse::TaskSearch { .. }
        | BotResponse::Tasks { .. }
        | BotResponse::Worker { .. }
        | BotResponse::Workers { .. }
        | BotResponse::WorkerDelivery { .. }
        | BotResponse::Automation { .. }
        | BotResponse::Automations { .. }
        | BotResponse::AutomationRun { .. }
        | BotResponse::AutomationRuns { .. }
        | BotResponse::AutomationEvents { .. }
        | BotResponse::AutomationDeleted { .. } => {}
    }
}

/// Queries the open page still owes. Called from the reducer's one tail hook.
pub fn tail_queries(state: &mut AppState, now: Instant) -> Vec<Effect> {
    let mut effects = Vec::new();
    if let Some(bot_ref) = state.bots.created.take() {
        effects.push(chat_effect(
            state,
            BotRequest::OpenChat {
                bot_ref,
                new_session: false,
                session_id: None,
                placement: host_placement(state),
                request_id: Some(CommandId::generate()),
            },
        ));
    }
    if let Some(session_id) = state.bots.pending_open.take() {
        effects.push(Effect::Send(ClientCommand::OpenSessionFor {
            requester_session_id: state.session_id.clone(),
            session_id,
        }));
    }
    if state.active_screen == Screen::Bots && !state.runtime_connected {
        state.bots.stale = true;
        state.bots.last_refresh = None;
        state.bots.list_query = None;
        state.bots.groups.query = None;
    }
    if state.active_screen == Screen::Bots
        && state.runtime_connected
        && state.bots.details.is_none()
        && state.bots.groups.dialog.is_none()
        && state.bots.groups.query.is_none()
        && state.bots.list_query.is_none()
        && state.bots.action_query.is_none()
        && state.bots.chat_query.is_none()
        && state
            .bots
            .last_refresh
            .is_none_or(|last| now.duration_since(last) >= REFRESH_INTERVAL)
    {
        effects.extend(list_effects(state));
    }
    effects
}

/// Transport-level failure for a `ManageBots` command. Rejects the latch so
/// Enter/Esc do not go dead.
pub fn observe_command_failure(state: &mut AppState, message: Option<&str>) {
    if state.active_screen == Screen::BotAutomations {
        crate::bot_automation::observe_failure(state, message);
        return;
    }
    let text = message.map(str::to_string).unwrap_or_else(|| {
        tr(state, "Bot request outcome is unknown", "Bot 请求结果未知").to_owned()
    });
    state.bots.list_query = None;
    state.bots.groups.query = None;
    state.bots.groups.opening = None;
    state.bots.stale = true;
    state.bots.chat_query = None;
    state.bots.action_query = None;
    if let Some(form) = state.bots.form.as_mut() {
        form.submitting = false;
        form.error = Some(text.clone());
    }
    if state.active_screen == Screen::Bots
        || state.bots.error.is_some()
        || state.bots.form.is_some()
    {
        state.bots.error = Some(text.clone());
    }
    state.notification = Some(Notification {
        level: leveler_client_protocol::NotificationLevel::Error,
        message: text,
    });
}

pub fn finish_soul_edit(state: &mut AppState, result: Result<String, String>) -> Vec<Effect> {
    let Some(edit) = state.bots.soul_edit.take() else {
        return Vec::new();
    };
    match result {
        Ok(text) => {
            if state.bots.action_query.is_some() {
                state.bots.error = Some(
                    tr(
                        state,
                        "A Bot action is already in flight; SOUL was not saved",
                        "已有 Bot 操作在途，SOUL 未保存",
                    )
                    .to_owned(),
                );
                return Vec::new();
            }
            if text.trim().is_empty() {
                state.bots.error = Some(
                    tr(
                        state,
                        "SOUL must not be empty; nothing was saved",
                        "SOUL 不能为空，未保存",
                    )
                    .to_owned(),
                );
                return Vec::new();
            }
            vec![action_effect(
                state,
                BotRequest::SetSoul {
                    bot_ref: edit.bot_id,
                    expected_version: edit.expected_version,
                    expected_soul_sha256: Some(edit.expected_sha256),
                    soul: text,
                },
            )]
        }
        Err(message) => {
            state.bots.error = Some(message.clone());
            state.notification = Some(Notification {
                level: leveler_client_protocol::NotificationLevel::Warning,
                message,
            });
            Vec::new()
        }
    }
}

pub fn wheel(state: &mut AppState, notches: isize) {
    if state.bots.navigating() || state.bots.inbox_open() {
        return;
    }
    if let Some(offset) = state.bots.details.as_mut() {
        *offset = offset.saturating_add_signed(notches);
        return;
    }
    if state.bots.form.is_some() || state.bots.groups.dialog.is_some() || state.bots.len() == 0 {
        return;
    }
    if notches < 0 {
        state.bots.selected = state.bots.selected.saturating_sub(notches.unsigned_abs());
    } else if state.bots.selected + notches as usize >= state.bots.len() {
        state.bots.selected = state.bots.len() - 1;
    } else {
        state.bots.selected += notches as usize;
    }
    state.bots.select_default_recipient();
}

pub fn select_row(state: &mut AppState, key: &str) {
    select_by_id(state, key);
    state.bots.select_default_recipient();
}

pub fn back(state: &mut AppState) {
    if state.bots.action_query.is_some() {
        return;
    }
    if state.bots.details.take().is_some() || state.bots.groups.dialog.take().is_some() {
        return;
    }
    if state.bots.confirm_delete.take().is_some() {
        return;
    }
    if state.bots.form.take().is_some() {
        clear_form_settings(state);
        return;
    }
    if state.bots.inbox.take().is_some() || navigation::back(state) {
        return;
    }
    state.bots.destination = None;
    state.active_screen = Screen::Conversation;
    state.screen_scroll = 0;
}

fn open_project_picker(state: &mut AppState) {
    let mut choices = vec![PlacementChoice::FollowContext, PlacementChoice::NoProject];
    let mut seen = std::collections::BTreeSet::new();
    let mut add = |path: Option<&str>, choices: &mut Vec<PlacementChoice>| {
        if let Some(path) = path.map(str::trim).filter(|path| !path.is_empty())
            && seen.insert(path.to_owned())
        {
            choices.push(PlacementChoice::Project(path.to_owned()));
        }
    };
    add(state.launch_repository.as_deref(), &mut choices);
    add(state.repository.as_deref(), &mut choices);
    for bot in &state.bots.list {
        add(bot.config.default_workspace.as_deref(), &mut choices);
        for session in &bot.sessions {
            if session.workspace_kind == leveler_client_protocol::bot::BotWorkspaceKind::Project {
                add(session.workspace.as_deref(), &mut choices);
            }
        }
    }
    choices.push(PlacementChoice::EnterPath);
    state.bots.project_picker = Some(ProjectPicker {
        choices,
        selected: 0,
        input: None,
    });
}

fn handle_project_picker_key(state: &mut AppState, key: &KeyEvent) -> Vec<Effect> {
    let Some(mut picker) = state.bots.project_picker.take() else {
        return Vec::new();
    };
    if let Some(input) = picker.input.as_mut() {
        match key.code {
            KeyCode::Esc => {
                picker.input = None;
            }
            KeyCode::Enter => {
                let value = input.trim().to_owned();
                match std::fs::canonicalize(&value) {
                    Ok(path) if path.is_dir() => {
                        state.bots.placement = Some(BotSessionPlacement::Project {
                            path: path.to_string_lossy().into_owned(),
                        });
                        state.bots.conversation = None;
                        state.bots.notice = Some(
                            tr(state, "Bot placement: project ", "Bot 执行位置：项目 ").to_owned()
                                + &path.to_string_lossy(),
                        );
                        return Vec::new();
                    }
                    _ => {
                        state.notification = Some(Notification {
                            level: leveler_client_protocol::NotificationLevel::Warning,
                            message: tr(
                                state,
                                "Project directory is unavailable",
                                "项目目录不可用",
                            )
                            .to_owned(),
                        });
                        picker.input = None;
                    }
                }
            }
            KeyCode::Backspace => {
                input.pop();
            }
            KeyCode::Char(ch) => input.push(ch),
            _ => {}
        }
        state.bots.project_picker = Some(picker);
        return Vec::new();
    }
    match key.code {
        KeyCode::Esc => {}
        KeyCode::Up | KeyCode::Char('k') => {
            picker.selected = picker.selected.saturating_sub(1);
            state.bots.project_picker = Some(picker);
        }
        KeyCode::Down | KeyCode::Char('j') => {
            if picker.selected + 1 < picker.choices.len() {
                picker.selected += 1;
            }
            state.bots.project_picker = Some(picker);
        }
        KeyCode::Enter => {
            if let Some(choice) = picker.choices.get(picker.selected).cloned() {
                match choice {
                    PlacementChoice::FollowContext => {
                        state.bots.placement = None;
                        state.bots.conversation = None;
                        state.bots.notice = Some(
                            tr(
                                state,
                                "Bot placement follows the current session context",
                                "Bot 执行位置跟随当前会话上下文",
                            )
                            .to_owned(),
                        );
                    }
                    PlacementChoice::NoProject => {
                        state.bots.placement = Some(BotSessionPlacement::Projectless);
                        state.bots.conversation = None;
                        state.bots.notice = Some(
                            tr(state, "Bot placement: No project", "Bot 执行位置：无项目")
                                .to_owned(),
                        );
                    }
                    PlacementChoice::Project(path) => {
                        state.bots.placement =
                            Some(BotSessionPlacement::Project { path: path.clone() });
                        state.bots.conversation = None;
                        state.bots.notice = Some(
                            tr(state, "Bot placement: project ", "Bot 执行位置：项目 ").to_owned()
                                + &path,
                        );
                    }
                    PlacementChoice::EnterPath => {
                        picker.input = Some(String::new());
                        state.bots.project_picker = Some(picker);
                    }
                }
            }
        }
        _ => state.bots.project_picker = Some(picker),
    }
    Vec::new()
}

fn open_conversation_picker(state: &mut AppState) -> Vec<Effect> {
    let Some(group) = state.bots.selected_group().cloned() else {
        return Vec::new();
    };
    let mut choices = vec![ConversationChoice::NewContext];
    for conversation in &group.conversations {
        let scope = match (&conversation.workspace, conversation.workspace_kind) {
            (Some(path), _) => path.clone(),
            (None, leveler_client_protocol::bot::BotWorkspaceKind::Managed) => {
                tr(state, "Session folder", "会话目录").to_owned()
            }
            _ => tr(state, "No project", "无项目").to_owned(),
        };
        choices.push(ConversationChoice::Existing {
            id: conversation.id.clone(),
            label: format!("{} · {scope}", conversation.id),
        });
    }
    state.bots.conversation_picker = Some(ConversationPicker {
        choices,
        selected: 0,
    });
    Vec::new()
}

fn handle_conversation_picker_key(state: &mut AppState, key: &KeyEvent) -> Vec<Effect> {
    let Some(mut picker) = state.bots.conversation_picker.take() else {
        return Vec::new();
    };
    match key.code {
        KeyCode::Esc => Vec::new(),
        KeyCode::Up | KeyCode::Char('k') => {
            picker.selected = picker.selected.saturating_sub(1);
            state.bots.conversation_picker = Some(picker);
            Vec::new()
        }
        KeyCode::Down | KeyCode::Char('j') => {
            if picker.selected + 1 < picker.choices.len() {
                picker.selected += 1;
            }
            state.bots.conversation_picker = Some(picker);
            Vec::new()
        }
        KeyCode::Enter => {
            match picker.choices.get(picker.selected).cloned() {
                Some(ConversationChoice::NewContext) => state.bots.conversation = None,
                Some(ConversationChoice::Existing { id, .. }) => {
                    state.bots.conversation = Some(id);
                }
                None => {}
            }
            group::handle_key(state, &KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
                .unwrap_or_default()
        }
        _ => {
            state.bots.conversation_picker = Some(picker);
            Vec::new()
        }
    }
}

pub fn handle_key(state: &mut AppState, key: &KeyEvent) -> Vec<Effect> {
    if state.bots.project_picker.is_some() {
        return handle_project_picker_key(state, key);
    }
    if state.bots.conversation_picker.is_some() {
        return handle_conversation_picker_key(state, key);
    }
    if state.bots.groups.dialog.is_some() {
        return group::handle_dialog(state, key);
    }
    if state.bots.form.is_some() {
        return form::key(state, key);
    }
    if let Some(bot_id) = state.bots.confirm_delete.clone() {
        match key.code {
            KeyCode::Char('y' | 'Y') => {
                if state.bots.action_query.is_some() {
                    return Vec::new();
                }
                state.bots.confirm_delete = None;
                return vec![action_effect(state, BotRequest::Delete { bot_ref: bot_id })];
            }
            KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => {
                state.bots.confirm_delete = None;
                return Vec::new();
            }
            _ => return Vec::new(),
        }
    }
    if let Some(scroll) = &mut state.bots.details {
        match key.code {
            KeyCode::Esc | KeyCode::Char('i') => state.bots.details = None,
            KeyCode::Up | KeyCode::Char('k') => *scroll = scroll.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => *scroll = scroll.saturating_add(1),
            _ => {}
        }
        return vec![];
    }
    if state.bots.inbox_open() {
        return attention::key(state, key);
    }
    if state.bots.navigating() {
        return navigation::key(state, key).unwrap_or_default();
    }
    if key.code == KeyCode::Char('i') && state.bots.selected_bot().is_some() {
        state.bots.details = Some(0);
        return vec![];
    }
    if let Some(destination) = state.bots.destination {
        match key.code {
            KeyCode::Enter => {
                let Some(bot) = state.bots.selected_bot() else {
                    return vec![];
                };
                let id = bot.id.to_string();
                state.bots.destination = None;
                select_by_id(state, &id);
                return match destination {
                    Screen::BotTasks => crate::bot_work::open_tasks_for_bot(state, &id),
                    Screen::BotWorkers => crate::bot_work::open_workers_for_bot(state, &id),
                    Screen::BotAutomations => crate::bot_automation::open_for_bot(state, &id),
                    _ => vec![],
                };
            }
            KeyCode::Esc => state.bots.destination = None,
            KeyCode::Up | KeyCode::Down | KeyCode::Char('j' | 'k' | 'r') => {}
            _ => return vec![],
        }
    }
    if !state.bots.choosing()
        && let Some(effects) = navigation::key(state, key)
    {
        return effects;
    }
    if let Some(effects) = group::handle_key(state, key) {
        return effects;
    }
    match key.code {
        KeyCode::Esc => {
            back(state);
            Vec::new()
        }
        KeyCode::Up | KeyCode::Char('k') => {
            state.bots.selected = state.bots.selected.saturating_sub(1);
            state.bots.select_default_recipient();
            Vec::new()
        }
        KeyCode::Down | KeyCode::Char('j') => {
            if state.bots.selected + 1 < state.bots.len() {
                state.bots.selected += 1;
                state.bots.select_default_recipient();
            }
            Vec::new()
        }
        KeyCode::Left => {
            state.bots.session_selected = state.bots.session_selected.saturating_sub(1);
            Vec::new()
        }
        KeyCode::Right => {
            let sessions = state.bots.session_count();
            if state.bots.session_selected + 1 < sessions {
                state.bots.session_selected += 1;
            }
            Vec::new()
        }
        KeyCode::Char('r') => {
            state.bots.error = None;
            if state.bots.list_query.is_none() {
                list_effects(state)
            } else {
                Vec::new()
            }
        }
        KeyCode::Char('!' | 'I') => attention::open(state, key.code == KeyCode::Char('I')),
        KeyCode::Char('n') => open_chat_selected(state, true),
        KeyCode::Enter => open_chat_selected(state, false),
        KeyCode::Char('o') => {
            let Some(bot) = state.bots.selected_bot() else {
                return Vec::new();
            };
            let Some(session) = bot.sessions.get(state.bots.session_selected) else {
                state.notification = Some(Notification {
                    level: leveler_client_protocol::NotificationLevel::Info,
                    message: tr(
                        state,
                        "This Bot has no session to open yet",
                        "该 Bot 暂无会话",
                    )
                    .to_owned(),
                });
                return Vec::new();
            };
            if state.bots.chat_query.is_some() {
                return Vec::new();
            }
            let Some(request) = existing_chat_request(bot.id.to_string(), session) else {
                state.bots.error =
                    Some(tr(state, "Unknown conversation location", "无法确认会话位置").to_owned());
                return vec![];
            };
            vec![chat_effect(state, request)]
        }
        KeyCode::Char('c') => form::open(state, None),
        KeyCode::Char('e') => {
            let Some(bot) = state.bots.selected_bot().cloned() else {
                return Vec::new();
            };
            form::open(state, Some(&bot))
        }
        KeyCode::Char('s') => {
            let Some(bot) = state.bots.selected_bot().cloned() else {
                return Vec::new();
            };
            if state.bots.action_query.is_some() {
                return Vec::new();
            }
            state.bots.soul_edit = Some(SoulEdit {
                bot_id: bot.id.to_string(),
                expected_version: bot.config_version,
                expected_sha256: bot.soul_sha256.clone(),
            });
            vec![Effect::OpenExternalEditor { text: bot.soul }]
        }
        KeyCode::Char('P') => {
            open_project_picker(state);
            Vec::new()
        }
        KeyCode::Char('C') => {
            if state.bots.selected_group().is_some() {
                open_conversation_picker(state)
            } else {
                Vec::new()
            }
        }
        KeyCode::Char('p') => {
            let Some(bot) = state.bots.selected_bot().cloned() else {
                return Vec::new();
            };
            if state.bots.action_query.is_some() {
                return Vec::new();
            }
            let request = match bot.lifecycle {
                BotLifecycle::Active => BotRequest::Pause {
                    bot_ref: bot.id.to_string(),
                    cancel_active: false,
                },
                BotLifecycle::Paused | BotLifecycle::Archived => BotRequest::Resume {
                    bot_ref: bot.id.to_string(),
                },
            };
            vec![action_effect(state, request)]
        }
        KeyCode::Char('a') => {
            let Some(bot) = state.bots.selected_bot().cloned() else {
                return Vec::new();
            };
            if state.bots.action_query.is_some() {
                return Vec::new();
            }
            vec![action_effect(
                state,
                BotRequest::Archive {
                    bot_ref: bot.id.to_string(),
                },
            )]
        }
        KeyCode::Char('t') => {
            if let Some(bot) = state.bots.selected_bot().cloned() {
                return crate::bot_work::open_tasks_for_bot(state, bot.id.as_str());
            }
            Vec::new()
        }
        KeyCode::Char('w') => {
            if let Some(bot) = state.bots.selected_bot().cloned() {
                return crate::bot_work::open_workers_for_bot(state, bot.id.as_str());
            }
            Vec::new()
        }
        KeyCode::Char('A') => {
            if let Some(bot) = state.bots.selected_bot().cloned() {
                return crate::bot_automation::open_for_bot(state, bot.id.as_str());
            }
            Vec::new()
        }
        KeyCode::Char('d') => {
            if let Some(bot) = state.bots.selected_bot() {
                if state.bots.action_query.is_some() {
                    return Vec::new();
                }
                state.bots.confirm_delete = Some(bot.id.to_string());
            }
            Vec::new()
        }
        _ => Vec::new(),
    }
}

fn existing_chat_request(
    bot_ref: String,
    session: &leveler_client_protocol::bot::BotSessionView,
) -> Option<BotRequest> {
    Some(BotRequest::OpenChat {
        bot_ref,
        session_id: Some(session.session_id.clone()),
        new_session: false,
        placement: match (session.workspace.as_deref(), session.workspace_kind) {
            (Some(path), BotWorkspaceKind::Project) => BotSessionPlacement::Project {
                path: path.to_owned(),
            },
            (None, BotWorkspaceKind::Projectless) => BotSessionPlacement::Projectless,
            // Only a managed history row needs to preserve its existing
            // directory without supplying a new human-selected base.
            (None, BotWorkspaceKind::Managed) => BotSessionPlacement::Default,
            _ => return None,
        },
        request_id: None,
    })
}

fn open_chat_selected(state: &mut AppState, new_session: bool) -> Vec<Effect> {
    let Some(bot) = state.bots.selected_bot().cloned() else {
        return Vec::new();
    };
    if state.bots.chat_query.is_some() {
        return Vec::new();
    }
    let request = BotRequest::OpenChat {
        bot_ref: bot.id.to_string(),
        session_id: None,
        new_session,
        placement: host_placement(state),
        request_id: Some(CommandId::generate()),
    };
    vec![chat_effect(state, request)]
}

pub fn render_screen(frame: &mut Frame, area: Rect, state: &mut AppState) {
    if state.bots.form.is_some() {
        form::render(frame, area, state);
        return;
    }
    let theme = state.theme.clone();
    let page = crate::secondary::SecondaryPage {
        title: tr(state, "Bots", "持久 Bot"),
        status: crate::secondary::main_status_spans(state, area.width as usize),
        hint: tr(
            state,
            "↑↓ select · Enter chat · P project · C conversation · ! Needs You · A automations · t Tasks · w Workers · n new chat · o open session · c new Bot · e edit · s SOUL · p pause/resume · a archive · d delete · r refresh · Esc back",
            "↑↓ 选择 · Enter 对话 · P 项目 · C 群聊会话 · ! 待处理 · A 自动化 · t 任务 · w Workers · n 新会话 · o 打开选中会话 · c 新建 Bot · e 编辑 · s 编辑 SOUL · p 暂停/恢复 · a 归档 · d 删除 · r 刷新 · Esc 返回",
        ),
    };
    let layout = crate::secondary::page_layout(state, area, 0);
    crate::secondary::draw_header(frame, state, &layout, &page);
    crate::secondary::draw_footer(frame, state, &layout, &page);
    let body = layout.content;
    if body.width == 0 || body.height == 0 {
        return;
    }
    if let Some(offset) = state.bots.details {
        render_diagnostics(frame, body, state, offset);
        return;
    }
    if state.bots.group_dialog() {
        group::render_dialog(frame, body, state);
        return;
    }
    if state.bots.project_picker.is_some() {
        render_project_picker(frame, body, state);
        return;
    }
    if state.bots.conversation_picker.is_some() {
        render_conversation_picker(frame, body, state);
        return;
    }
    if let Some(id) = &state.bots.confirm_delete {
        let target = state
            .bots
            .list
            .iter()
            .find(|bot| bot.id.as_str() == id)
            .map(|bot| format!("{} · {id}", bot.name))
            .unwrap_or_else(|| id.clone());
        let lines = vec![
            Line::from(Span::styled(
                tr(state, "Confirm Bot deletion", "确认删除 Bot"),
                Style::default()
                    .fg(theme.status.error)
                    .add_modifier(Modifier::BOLD),
            )),
            Line::from(""),
            Line::from(format!(
                "{} {}",
                tr(
                    state,
                    "Delete record and SOUL.md for",
                    "将删除以下 Bot 的记录与 SOUL.md:"
                ),
                target
            )),
            Line::from(tr(
                state,
                "Session history and shared MindSpace knowledge are preserved.",
                "会话历史与共享 MindSpace 知识会保留。",
            )),
            Line::from(""),
            Line::from(tr(
                state,
                "Press y to confirm, n or Esc to cancel.",
                "按 y 确认，n 或 Esc 取消。",
            )),
        ];
        frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: true }), body);
        return;
    }
    if state.bots.inbox_open() {
        attention::render(frame, body, state);
        return;
    }
    let Some(body) = navigation::render(frame, body, state) else {
        return;
    };
    let columns = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Percentage(44),
            Constraint::Length(2),
            Constraint::Percentage(54),
        ])
        .split(body);
    render_list(frame, columns[0], state, &theme);
    render_detail(frame, columns[2], state, &theme);
}

fn render_project_picker(frame: &mut Frame, area: Rect, state: &mut AppState) {
    let theme = state.theme.clone();
    let Some(picker) = state.bots.project_picker.as_ref() else {
        return;
    };
    let mut lines = vec![Line::from(Span::styled(
        tr(state, "Choose Bot execution context", "选择 Bot 执行位置"),
        Style::default()
            .fg(theme.accent.primary)
            .add_modifier(Modifier::BOLD),
    ))];
    if let Some(input) = &picker.input {
        lines.push(Line::from(format!(
            "{} {input}_",
            tr(state, "Project directory:", "项目目录：")
        )));
        lines.push(Line::from(tr(
            state,
            "Enter confirm · Esc cancel",
            "Enter 确认 · Esc 取消",
        )));
    } else {
        for (index, choice) in picker.choices.iter().enumerate() {
            let label = match choice {
                PlacementChoice::FollowContext => tr(
                    state,
                    "Follow current session context",
                    "跟随当前会话上下文",
                )
                .to_owned(),
                PlacementChoice::NoProject => tr(state, "No project", "无项目").to_owned(),
                PlacementChoice::Project(path) => path.clone(),
                PlacementChoice::EnterPath => {
                    tr(state, "Enter another project path…", "输入其他项目路径…").to_owned()
                }
            };
            let marker = if index == picker.selected {
                "› "
            } else {
                "  "
            };
            let style = if index == picker.selected {
                Style::default()
                    .fg(theme.accent.primary)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default()
            };
            lines.push(Line::from(Span::styled(format!("{marker}{label}"), style)));
        }
        lines.push(Line::from(tr(
            state,
            "↑↓ choose · Enter apply · Esc cancel",
            "↑↓ 选择 · Enter 应用 · Esc 取消",
        )));
    }
    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: true }), area);
}

fn render_conversation_picker(frame: &mut Frame, area: Rect, state: &mut AppState) {
    let theme = state.theme.clone();
    let Some(picker) = state.bots.conversation_picker.as_ref() else {
        return;
    };
    let mut lines = vec![Line::from(Span::styled(
        tr(state, "Choose Group conversation", "选择群聊会话"),
        Style::default()
            .fg(theme.accent.primary)
            .add_modifier(Modifier::BOLD),
    ))];
    for (index, choice) in picker.choices.iter().enumerate() {
        let label = match choice {
            ConversationChoice::NewContext => tr(
                state,
                "New conversation in the chosen project context",
                "在选择的项目上下文中新建群聊",
            )
            .to_owned(),
            ConversationChoice::Existing { label, .. } => label.clone(),
        };
        let marker = if index == picker.selected {
            "› "
        } else {
            "  "
        };
        let style = if index == picker.selected {
            Style::default()
                .fg(theme.accent.primary)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default()
        };
        lines.push(Line::from(Span::styled(format!("{marker}{label}"), style)));
    }
    lines.push(Line::from(tr(
        state,
        "↑↓ choose · Enter open · Esc cancel",
        "↑↓ 选择 · Enter 打开 · Esc 取消",
    )));
    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: true }), area);
}

fn render_list(frame: &mut Frame, area: Rect, state: &mut AppState, theme: &crate::theme::Theme) {
    let mut lines: Vec<Line<'static>> = Vec::new();
    let mut hits = Vec::new();
    let mut focus = 0;
    if state.bots.len() == 0 {
        lines.push(Line::from(Span::styled(
            if state.bots.list_query.is_some() {
                tr(state, "Loading Bots…", "正在读取 Bot…")
            } else if state.bots.nav.filter != navigation::Filter::All
                || !state.bots.nav.search.is_empty()
            {
                tr(state, "No matches · Esc clear", "无匹配 · Esc 清空")
            } else if state.bots.choosing() {
                tr(state, "Create a Bot in /bots", "请到 /bots 新建 Bot")
            } else {
                tr(
                    state,
                    "No persistent Bots yet. Press c to create one.",
                    "暂无持久 Bot，按 c 新建。",
                )
            },
            Style::default().fg(theme.text.muted),
        )));
    }
    if let Some(placement) = &state.bots.placement {
        let label = match placement {
            BotSessionPlacement::Project { path } => {
                format!(
                    "{} {path}",
                    tr(state, "Placement · project", "执行位置 · 项目")
                )
            }
            BotSessionPlacement::Projectless => {
                tr(state, "Placement · no project", "执行位置 · 无项目").to_owned()
            }
            BotSessionPlacement::SessionWorkspace { base } => {
                format!(
                    "{} {base}",
                    tr(state, "Placement · session folder", "执行位置 · 会话目录")
                )
            }
            BotSessionPlacement::Default => {
                tr(state, "Placement · default", "执行位置 · 默认").to_owned()
            }
        };
        lines.push(Line::from(Span::styled(
            label,
            Style::default().fg(theme.text.muted),
        )));
    }
    if let Some(conversation) = &state.bots.conversation {
        lines.push(Line::from(Span::styled(
            format!(
                "{} {conversation}",
                tr(state, "Group conversation", "群聊会话")
            ),
            Style::default().fg(theme.text.muted),
        )));
    }
    let counts = attention::counts(&state.bots);
    let mut names = std::collections::HashMap::new();
    for bot in &state.bots.list {
        *names.entry(&bot.name).or_insert(0) += 1;
    }
    for index in 0..state.bots.len() {
        let selected = index == state.bots.selected;
        if selected {
            focus = lines.len();
        }
        let style = if selected {
            Style::default()
                .fg(theme.accent.primary)
                .add_modifier(Modifier::REVERSED | Modifier::BOLD)
        } else {
            Style::default().fg(theme.text.secondary)
        };
        let pending = state
            .bots
            .row_id(index)
            .and_then(|id| counts.get(id))
            .copied()
            .unwrap_or_default();
        let marker = if pending > 0 {
            format!(" [{pending}!]")
        } else {
            String::new()
        };
        let bot = match state.bots.row(index) {
            Row::Bot(i) => &state.bots.list[i],
            Row::Group(i) => {
                let group = &state.bots.groups.list[i];
                hits.push(crate::render::RowHitSpec {
                    line: lines.len(),
                    height: 2,
                    key: group.id.clone(),
                });
                lines.push(Line::styled(
                    format!(
                        "◎ {}{marker}",
                        crate::render::truncate_display(
                            &group.name,
                            (area.width as usize).saturating_sub(2 + marker.width())
                        )
                    ),
                    style,
                ));
                lines.push(Line::styled(
                    format!("    {}", group::mode_label(state, group.mode)),
                    Style::default().fg(theme.text.muted),
                ));
                continue;
            }
        };
        let line = lines.len();
        let width = area.width.saturating_sub(2) as usize;
        let lifecycle = lifecycle_label(state, bot.lifecycle);
        let runtime = runtime_state_label(state, bot.runtime_state);
        let mut status = format!("  {lifecycle}  {runtime}{marker}");
        if bot.name.width() + status.width() > width {
            let primary = if bot.runtime_state == BotRuntimeState::Idle
                || bot.lifecycle != BotLifecycle::Active
            {
                lifecycle
            } else {
                runtime
            };
            status = format!("  {primary}{marker}");
        }
        if status.width() + 5 > width {
            status = marker;
        }
        if status.width() + 1 > width {
            status.clear();
        }
        let name = crate::render::truncate_display(&bot.name, width.saturating_sub(status.width()));
        lines.push(Line::styled(format!("● {name}{status}"), style));
        lines.push(Line::from(Span::styled(
            format!(
                "    {}",
                if names[&bot.name] > 1 {
                    bot.id.to_string()
                } else {
                    let project = bot
                        .config
                        .default_workspace
                        .as_deref()
                        .map(|path| fit_path(path, 24))
                        .unwrap_or_else(|| tr(state, "No project", "无项目").to_owned());
                    let detail = if bot.description.is_empty() || bot.description == bot.name {
                        format!("{} · {}", tr(state, "Sessions", "会话"), bot.sessions.len())
                    } else {
                        bot.description.clone()
                    };
                    crate::render::truncate_display(
                        &format!("{project} · {detail}"),
                        area.width.saturating_sub(4) as usize,
                    )
                }
            ),
            Style::default().fg(theme.text.muted),
        )));
        hits.push(crate::render::RowHitSpec {
            line,
            height: 2,
            key: bot.id.to_string(),
        });
    }
    if let Some(error) = &state.bots.error {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            error.replace('\n', " "),
            Style::default().fg(theme.status.error),
        )));
    }
    if let Some(notice) = &state.bots.notice {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            notice.clone(),
            Style::default().fg(theme.status.success),
        )));
    }
    crate::render::render_list_rows_with_spans(
        frame,
        area,
        lines,
        &hits,
        focus,
        theme,
        &mut state.screen_rows,
    );
}

fn render_diagnostics(frame: &mut Frame, area: Rect, state: &mut AppState, offset: usize) {
    let Some(bot) = state.bots.selected_bot() else {
        state.bots.details = None;
        return;
    };
    let c = &bot.config;
    let mut rows = vec![
        format!("{} · {} · v{}", bot.name, bot.id, bot.config_version),
        c.default_workspace
            .clone()
            .unwrap_or_else(|| tr(state, "No project", "无项目").into()),
        format!(
            "{} · {}",
            c.permission_mode.as_str(),
            c.model
                .as_ref()
                .map(ToString::to_string)
                .unwrap_or_else(|| tr(state, "Default model", "默认模型").to_owned())
        ),
        format!(
            "{} · {}",
            tr(state, "Thinking", "Thinking"),
            c.thinking
                .map(|level| level.as_str())
                .unwrap_or(tr(state, "inherit", "继承"))
        ),
        format!("SOUL v{} · {}", bot.soul_version, bot.soul_sha256),
    ];
    // Capabilities are not Bot configuration: tools, Skills, MCP and
    // knowledge follow the ordinary Agent surface of the execution context.
    rows.push(
        tr(
            state,
            "Tools, Skills, MCP and knowledge follow the ordinary Agent surface",
            "工具、Skills、MCP 与知识沿用普通 Agent 能力",
        )
        .to_string(),
    );
    for session in &bot.sessions {
        rows.push(format!(
            "{} · {} · {} · {}",
            session.session_id,
            session.status,
            session.updated_at,
            session.title.as_deref().unwrap_or_default()
        ));
    }
    for interaction in &bot.pending {
        rows.push(format!(
            "{} · {} · {} · {}",
            interaction.updated_at,
            interaction_label(state, interaction.state),
            fit_path(
                interaction.workspace.as_deref().unwrap_or("—"),
                area.width.saturating_sub(4) as usize
            ),
            attention::display_text(&interaction.summary).unwrap_or_default()
        ));
    }
    let lines = rows
        .into_iter()
        .flat_map(|row| crate::render::wrap(&row, area.width as usize))
        .collect::<Vec<_>>();
    let start = offset.min(lines.len().saturating_sub(area.height as usize));
    state.bots.details = Some(start);
    frame.render_widget(
        Paragraph::new(
            lines
                .into_iter()
                .skip(start)
                .take(area.height as usize)
                .map(Line::from)
                .collect::<Vec<_>>(),
        ),
        area,
    );
}

fn render_detail(frame: &mut Frame, area: Rect, state: &AppState, theme: &crate::theme::Theme) {
    if let Some(group) = state.bots.selected_group() {
        group::render_detail(frame, area, state, group);
        return;
    }
    let Some(bot) = state.bots.selected_bot() else {
        frame.render_widget(Paragraph::new(""), area);
        return;
    };
    let mut lines = vec![Line::styled(
        bot.name.clone(),
        Style::default()
            .fg(theme.accent.primary)
            .add_modifier(Modifier::BOLD),
    )];
    if !bot.description.is_empty() && bot.description != bot.name {
        lines.push(Line::from(bot.description.replace(['\n', '\r'], " ")));
    }
    lines.push(Line::from(fit_path(
        bot.config.default_workspace.as_deref().unwrap_or("—"),
        area.width as usize,
    )));
    if let Some(workspace) = bot.config.default_workspace.as_deref()
        && state.repository.as_deref() != Some(workspace)
    {
        lines.push(Line::styled(
            tr(
                state,
                "This is the default project for new chats only. Use its own project runtime to work there.",
                "默认项目仅用于新会话预选；要在该项目执行，请在对应项目 Runtime 打开会话。",
            ),
            Style::default().fg(theme.status.warning),
        ));
    }
    lines.push(Line::from(format!(
        "{} · {}",
        form::permission_label(state, bot.config.permission_mode),
        bot.config
            .model
            .as_ref()
            .map(ToString::to_string)
            .unwrap_or_else(|| tr(state, "Default model", "默认模型").to_owned())
    )));
    if let Some(thinking) = bot.config.thinking {
        lines.push(Line::from(format!(
            "{} · {}",
            tr(state, "Thinking", "Thinking"),
            thinking.as_str()
        )));
    }
    let mut focus = 0;
    if state.bots.choosing() {
        if state
            .bots
            .list
            .iter()
            .any(|other| other.id != bot.id && other.name == bot.name)
        {
            lines.extend(
                crate::render::wrap(&format!("ID  {}", bot.id), area.width.max(1) as usize)
                    .into_iter()
                    .map(Line::from),
            );
        }
        frame.render_widget(Paragraph::new(lines), area);
        return;
    }
    {
        lines.push(Line::styled(
            format!(
                "{} ({}) · {}",
                tr(state, "Sessions", "会话"),
                bot.sessions.len(),
                tr(state, "←→ choose · o open", "←→ 选择 · o 打开")
            ),
            Style::default().add_modifier(Modifier::BOLD),
        ));
        if bot.sessions.is_empty() {
            lines.push(Line::styled(
                tr(state, "Enter to start a chat", "按 Enter 开始对话"),
                Style::default().fg(theme.text.muted),
            ));
        }
        for (index, session) in bot.sessions.iter().enumerate() {
            let selected = index == state.bots.session_selected;
            let style = if selected {
                focus = lines.len();
                Style::default()
                    .fg(theme.accent.primary)
                    .add_modifier(Modifier::REVERSED)
            } else {
                Style::default().fg(theme.text.secondary)
            };
            let title = session
                .title
                .as_deref()
                .filter(|v| !v.trim().is_empty())
                .or(session.worker_title.as_deref())
                .or_else(|| {
                    (!session.goal.is_empty() && session.goal != "interactive session")
                        .then_some(session.goal.as_str())
                })
                .unwrap_or_else(|| tr(state, "Untitled chat", "未命名会话"));
            let worker = if session.worker_id.is_some() {
                "Worker · "
            } else {
                ""
            };
            let status = if session.archived {
                tr(state, "Archived", "已归档")
            } else {
                runtime_state_label(state, session.runtime_state)
            };
            let location = match (&session.workspace, session.workspace_kind) {
                (Some(path), _) => fit_path(path, 28),
                (None, BotWorkspaceKind::Managed) => tr(state, "Managed", "会话目录").to_owned(),
                (None, BotWorkspaceKind::Projectless) => {
                    tr(state, "No project", "无项目").to_owned()
                }
                _ => tr(state, "Unknown project", "项目未知").to_owned(),
            };
            lines.push(Line::styled(
                format!(
                    "{} {worker}{} · {location} · {status}",
                    if selected { "›" } else { " " },
                    title.replace(['\n', '\r'], " ")
                ),
                style,
            ));
        }
    }
    lines.extend(attention::preview(state, bot.id.as_str()));
    lines.push(Line::styled(
        tr(
            state,
            "t tasks · w Workers · A automations",
            "t 任务 · w Worker · A 自动化",
        ),
        Style::default().fg(theme.text.secondary),
    ));
    lines.push(Line::styled(
        tr(state, "SOUL preview · s edit", "SOUL 预览 · s 编辑"),
        Style::default().fg(theme.text.muted),
    ));
    if let Some(error) = &bot.soul_error {
        lines.push(Line::styled(
            error.clone(),
            Style::default().fg(theme.status.error),
        ));
    }
    for line in bot.soul.lines().take(4) {
        lines.push(Line::styled(
            format!("  {line}"),
            Style::default().fg(theme.text.secondary),
        ));
    }
    let start = (focus + 1).saturating_sub(area.height as usize);
    frame.render_widget(
        Paragraph::new(lines.into_iter().skip(start).collect::<Vec<_>>()),
        area,
    );
}

pub(crate) fn interaction_label(
    state: &AppState,
    interaction: BotInteractionState,
) -> &'static str {
    match interaction {
        BotInteractionState::Pending => tr(state, "pending", "待处理"),
        BotInteractionState::Invalidated => tr(
            state,
            "invalidated · needs reconfirmation",
            "已失效 · 需重新确认",
        ),
        BotInteractionState::Approved => tr(state, "approved", "已批准"),
        BotInteractionState::Denied => tr(state, "denied", "已拒绝"),
        BotInteractionState::Answered => tr(state, "answered", "已回答"),
        BotInteractionState::Skipped => tr(state, "skipped", "已跳过"),
        BotInteractionState::Cancelled => tr(state, "cancelled", "已取消"),
    }
}
fn lifecycle_label(state: &AppState, lifecycle: BotLifecycle) -> &'static str {
    match lifecycle {
        BotLifecycle::Active => tr(state, "active", "已启用"),
        BotLifecycle::Paused => tr(state, "paused", "已暂停"),
        BotLifecycle::Archived => tr(state, "archived", "已归档"),
    }
}
pub(crate) fn runtime_state_label(state: &AppState, runtime: BotRuntimeState) -> &'static str {
    match runtime {
        BotRuntimeState::Idle => tr(state, "idle", "空闲"),
        BotRuntimeState::Running => tr(state, "running", "运行中"),
        BotRuntimeState::NeedsUser => tr(state, "Needs You", "需要处理"),
        BotRuntimeState::Unknown => tr(state, "unknown", "未知"),
    }
}

pub(crate) fn list_effects(state: &mut AppState) -> Vec<Effect> {
    let query_id = CommandId::generate();
    state.bots.groups.query = Some(query_id.clone());
    vec![
        list_effect(state),
        Effect::Send(ClientCommand::ManageBots {
            requester_session_id: state.session_id.clone(),
            query_id,
            request: Box::new(BotRequest::GroupList),
        }),
    ]
}
