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

use leveler_client_protocol::bot::{
    BotCreate, BotInteractionKind, BotInteractionState, BotLifecycle, BotRequest, BotResponse,
    BotRuntimeState, BotUpdate, BotView,
};
use leveler_client_protocol::{ClientCommand, CommandId, PermissionProfile, SessionId};

use crate::action::Effect;
use crate::screen::Screen;
use crate::state::{AppState, Notification};

mod group;
use group::{GroupState, Row};

const REFRESH_INTERVAL: Duration = Duration::from_secs(2);

#[derive(Debug, Clone)]
pub struct SoulEdit {
    pub bot_id: String,
    pub expected_version: u64,
    pub expected_sha256: String,
}

#[derive(Debug, Clone)]
pub struct FormField {
    pub key: &'static str,
    pub label: &'static str,
    pub value: String,
}

#[derive(Debug, Clone)]
pub struct BotForm {
    pub editing: Option<(String, u64)>,
    pub fields: Vec<FormField>,
    pub focus: usize,
    pub submitting: bool,
    pub error: Option<String>,
}

impl BotForm {
    fn create() -> Self {
        Self {
            editing: None,
            fields: vec![
                field("name", "Name", ""),
                field("description", "Responsibility", ""),
                field("workspace", "Workspace (blank = current)", ""),
                field("model", "Model (blank = default)", ""),
                field(
                    "permission",
                    "Permission (request_approval|assisted|full_access)",
                    "request_approval",
                ),
                field(
                    "tools",
                    "Allowed tools (comma separated)",
                    "read, edit, write, command, read_project_rules, update_plan",
                ),
                field("skills", "Allowed skills (comma separated)", ""),
                field("mcp", "Allowed MCP servers (comma separated)", ""),
                field(
                    "knowledge_read",
                    "Knowledge read prefixes (comma separated)",
                    "",
                ),
                field(
                    "knowledge_write",
                    "Knowledge write prefixes (comma separated)",
                    "",
                ),
                field("soul", "Initial SOUL (optional single line)", ""),
            ],
            focus: 0,
            submitting: false,
            error: None,
        }
    }

    fn edit(bot: &BotView) -> Self {
        let permission = bot.config.permission_mode.as_str().to_owned();
        Self {
            editing: Some((bot.id.to_string(), bot.config_version)),
            fields: vec![
                field("name", "Name", &bot.name),
                field("description", "Responsibility", &bot.description),
                field("workspace", "Workspace", &bot.config.workspace),
                field(
                    "model",
                    "Model (blank = default)",
                    &bot.config
                        .model
                        .as_ref()
                        .map(ToString::to_string)
                        .unwrap_or_default(),
                ),
                field("permission", "Permission", &permission),
                field(
                    "tools",
                    "Allowed tools (comma separated)",
                    &bot.config.allowed_tools.join(", "),
                ),
                field(
                    "skills",
                    "Allowed skills (comma separated)",
                    &bot.config.allowed_skills.join(", "),
                ),
                field(
                    "mcp",
                    "Allowed MCP servers (comma separated)",
                    &bot.config.allowed_mcp.join(", "),
                ),
                field(
                    "knowledge_read",
                    "Knowledge read prefixes",
                    &bot.config.knowledge_read.join(", "),
                ),
                field(
                    "knowledge_write",
                    "Knowledge write prefixes",
                    &bot.config.knowledge_write.join(", "),
                ),
            ],
            focus: 0,
            submitting: false,
            error: None,
        }
    }

    fn value(&self, key: &str) -> &str {
        self.fields
            .iter()
            .find(|field| field.key == key)
            .map(|field| field.value.as_str())
            .unwrap_or("")
    }
}

fn field(key: &'static str, label: &'static str, value: &str) -> FormField {
    FormField {
        key,
        label,
        value: value.to_owned(),
    }
}

#[derive(Debug, Default)]
pub struct BotsState {
    pub list: Vec<BotView>,
    groups: GroupState,
    pub selected: usize,
    pub session_selected: usize,
    pub form: Option<BotForm>,
    pub confirm_delete: Option<String>,
    pub list_query: Option<CommandId>,
    pub chat_query: Option<CommandId>,
    pub action_query: Option<CommandId>,
    pub pending_open: Option<SessionId>,
    pub soul_edit: Option<SoulEdit>,
    pub notice: Option<String>,
    pub error: Option<String>,
    pub last_refresh: Option<Instant>,
}

impl BotsState {
    pub fn reset(&mut self) {
        *self = Self::default();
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

pub fn open(state: &mut AppState) -> Vec<Effect> {
    if state.active_screen == Screen::Bots {
        state.active_screen = Screen::Conversation;
        state.screen_scroll = 0;
        return Vec::new();
    }
    state.bots.form = None;
    state.bots.groups.dialog = None;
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
    let bot_ref = command
        .split_once(char::is_whitespace)
        .map(|(_, rest)| rest.trim())
        .unwrap_or("");
    if bot_ref.is_empty() {
        state.notification = Some(Notification {
            level: leveler_client_protocol::NotificationLevel::Warning,
            message: tr(state, "Usage: /bot <name-or-id>", "用法: /bot <名称或 ID>").to_owned(),
        });
        return Vec::new();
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
            state.bots.list = bots;
            state.bots.reorder();
            if let Some(id) = selected_id {
                select_by_id(state, &id);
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
            state.bots.reorder();
            select_by_id(state, &id);
            clamp_selection(state);
            state.bots.action_query = None;
            state.bots.form = None;
            state.bots.confirm_delete = None;
            state.bots.error = None;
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
            }
            if let Some(form) = state.bots.form.as_mut() {
                form.submitting = false;
                form.error = Some(text.clone());
            }
            state.bots.error = Some(text);
            state.notification = Some(Notification {
                level: leveler_client_protocol::NotificationLevel::Warning,
                message: notice,
            });
        }
        BotResponse::Groups { .. }
        | BotResponse::Task { .. }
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
    if let Some(session_id) = state.bots.pending_open.take() {
        effects.push(Effect::Send(ClientCommand::OpenSessionFor {
            requester_session_id: state.session_id.clone(),
            session_id,
        }));
    }
    if state.active_screen == Screen::Bots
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
    let text = message.map(str::to_string).unwrap_or_else(|| {
        tr(state, "Bot request outcome is unknown", "Bot 请求结果未知").to_owned()
    });
    state.bots.list_query = None;
    state.bots.groups.query = None;
    state.bots.groups.opening = None;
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

fn parse_list(raw: &str) -> Vec<String> {
    raw.split(',')
        .map(str::trim)
        .filter(|item| !item.is_empty())
        .map(str::to_owned)
        .collect()
}

fn parse_wire_mode(raw: &str) -> Result<PermissionProfile, String> {
    PermissionProfile::parse(raw).ok_or_else(|| {
        format!("unknown permission mode `{raw}`; use request_approval, assisted or full_access")
    })
}

fn parse_model(raw: &str) -> Result<Option<leveler_model::ModelRef>, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    leveler_model::ModelRef::parse(trimmed)
        .map(Some)
        .ok_or_else(|| format!("`{trimmed}` is not a valid model reference"))
}

fn submit_form(state: &mut AppState, form: BotForm) -> Vec<Effect> {
    let name = form.value("name").trim().to_owned();
    if name.is_empty() {
        let mut form = form;
        form.submitting = false;
        form.error = Some(tr(state, "Name is required", "名称不能为空").to_owned());
        state.bots.form = Some(form);
        return Vec::new();
    }
    let description = form.value("description").trim().to_owned();
    let workspace = form.value("workspace").trim().to_owned();
    let model = match parse_model(form.value("model")) {
        Ok(model) => model,
        Err(error) => return form_error(state, form, error),
    };
    let permission = match parse_wire_mode(form.value("permission")) {
        Ok(mode) => mode,
        Err(error) => return form_error(state, form, error),
    };
    let tools = parse_list(form.value("tools"));
    let skills = parse_list(form.value("skills"));
    let mcp = parse_list(form.value("mcp"));
    let knowledge_read = parse_list(form.value("knowledge_read"));
    let knowledge_write = parse_list(form.value("knowledge_write"));
    let request = match &form.editing {
        Some((bot_id, version)) => BotRequest::Update {
            bot_ref: bot_id.clone(),
            expected_version: *version,
            update: BotUpdate {
                name,
                description,
                config: leveler_client_protocol::bot::BotConfig {
                    model,
                    workspace,
                    permission_mode: permission,
                    allowed_tools: tools,
                    allowed_skills: skills,
                    allowed_mcp: mcp,
                    knowledge_read,
                    knowledge_write,
                },
            },
        },
        None => {
            let soul = form.value("soul").trim();
            BotRequest::Create {
                request_id: Some(CommandId::generate()),
                create: BotCreate {
                    name,
                    description,
                    soul: (!soul.is_empty()).then(|| soul.to_owned()),
                    model,
                    workspace: (!workspace.is_empty()).then_some(workspace),
                    permission_mode: Some(permission),
                    allowed_tools: Some(tools),
                    allowed_skills: Some(skills),
                    allowed_mcp: Some(mcp),
                    knowledge_read: Some(knowledge_read),
                    knowledge_write: Some(knowledge_write),
                },
            }
        }
    };
    let mut form = form;
    form.submitting = true;
    form.error = None;
    state.bots.form = Some(form);
    vec![action_effect(state, request)]
}

fn form_error(state: &mut AppState, mut form: BotForm, error: String) -> Vec<Effect> {
    form.submitting = false;
    form.error = Some(error);
    state.bots.form = Some(form);
    Vec::new()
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
    if state.bots.groups.dialog.take().is_some() {
        return;
    }
    if state.bots.confirm_delete.take().is_some() {
        return;
    }
    if let Some(form) = state.bots.form.take() {
        let _ = form;
        return;
    }
    state.active_screen = Screen::Conversation;
    state.screen_scroll = 0;
}

pub fn handle_key(state: &mut AppState, key: &KeyEvent) -> Vec<Effect> {
    if state.bots.groups.dialog.is_some() {
        return group::handle_dialog(state, key);
    }
    if state.bots.form.is_some() {
        return handle_form_key(state, key);
    }
    if let Some(bot_id) = state.bots.confirm_delete.clone() {
        match key.code {
            KeyCode::Char('y') | KeyCode::Char('Y') | KeyCode::Enter => {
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
        KeyCode::Char('!') => {
            let Some(bot) = state.bots.selected_bot() else {
                return vec![];
            };
            if !bot.accessible_here {
                state.bots.notice = Some(
                    tr(
                        state,
                        "Open this Bot in its workspace",
                        "请在此 Bot 所属工作区打开",
                    )
                    .into(),
                );
                return vec![];
            }
            let Some(item) = bot
                .pending
                .iter()
                .find(|item| item.state == BotInteractionState::Pending)
            else {
                state.bots.notice = Some(tr(state, "No pending requests", "暂无待处理事项").into());
                return vec![];
            };
            let session_id = item.session_id.clone();
            state.active_screen = Screen::Conversation;
            state.screen_scroll = 0;
            vec![Effect::Send(ClientCommand::OpenSessionFor {
                requester_session_id: state.session_id.clone(),
                session_id,
            })]
        }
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
            let request = BotRequest::OpenChat {
                bot_ref: bot.id.to_string(),
                session_id: Some(session.session_id.clone()),
                new_session: false,
                request_id: None,
            };
            vec![chat_effect(state, request)]
        }
        KeyCode::Char('c') => {
            state.bots.form = Some(BotForm::create());
            Vec::new()
        }
        KeyCode::Char('e') => {
            let Some(bot) = state.bots.selected_bot().cloned() else {
                return Vec::new();
            };
            state.bots.form = Some(BotForm::edit(&bot));
            Vec::new()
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

fn open_chat_selected(state: &mut AppState, new_session: bool) -> Vec<Effect> {
    let Some(bot) = state.bots.selected_bot().cloned() else {
        return Vec::new();
    };
    if state.bots.chat_query.is_some() {
        return Vec::new();
    }
    if !bot.accessible_here {
        state.notification = Some(Notification {
            level: leveler_client_protocol::NotificationLevel::Warning,
            message: format!(
                "{} ({})",
                tr(
                    state,
                    "This runtime does not serve the Bot's workspace; open it from that workspace",
                    "当前 Runtime 不服务该 Bot 的工作空间，请在对应工作空间打开"
                ),
                bot.config.workspace
            ),
        });
        return Vec::new();
    }
    let request = BotRequest::OpenChat {
        bot_ref: bot.id.to_string(),
        session_id: None,
        new_session,
        request_id: Some(CommandId::generate()),
    };
    vec![chat_effect(state, request)]
}

fn handle_form_key(state: &mut AppState, key: &KeyEvent) -> Vec<Effect> {
    let Some(form) = state.bots.form.as_mut() else {
        return Vec::new();
    };
    if form.submitting {
        if key.code == KeyCode::Esc {
            form.submitting = false;
        }
        return Vec::new();
    }
    match key.code {
        KeyCode::Esc => {
            state.bots.form = None;
            Vec::new()
        }
        KeyCode::Tab | KeyCode::Down => {
            let len = form.fields.len();
            form.focus = (form.focus + 1) % len.max(1);
            Vec::new()
        }
        KeyCode::BackTab | KeyCode::Up => {
            let len = form.fields.len();
            form.focus = form.focus.saturating_sub(1).min(len.saturating_sub(1));
            Vec::new()
        }
        KeyCode::Enter => {
            let Some(form) = state.bots.form.take() else {
                return Vec::new();
            };
            submit_form(state, form)
        }
        KeyCode::Backspace => {
            let focus = form.focus;
            if let Some(field) = form.fields.get_mut(focus) {
                field.value.pop();
            }
            Vec::new()
        }
        KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
            let focus = form.focus;
            if let Some(field) = form.fields.get_mut(focus) {
                field.value.clear();
            }
            Vec::new()
        }
        KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
            let focus = form.focus;
            if let Some(field) = form.fields.get_mut(focus)
                && field.value.chars().count() < 512
            {
                field.value.push(c);
            }
            Vec::new()
        }
        _ => Vec::new(),
    }
}

pub fn render_screen(frame: &mut Frame, area: Rect, state: &mut AppState) {
    if state.bots.form.is_some() {
        render_form(frame, area, state);
        return;
    }
    let theme = state.theme.clone();
    let page = crate::secondary::SecondaryPage {
        title: tr(state, "Bots", "持久 Bot"),
        status: crate::secondary::main_status_spans(state, area.width as usize),
        hint: tr(
            state,
            "↑↓ select · Enter chat · ! Needs You · A automations · t Tasks · w Workers · n new chat · o open session · c new Bot · e edit · s SOUL · p pause/resume · a archive · d delete · r refresh · Esc back",
            "↑↓ 选择 · Enter 对话 · ! 待处理 · A 自动化 · t 任务 · w Workers · n 新会话 · o 打开选中会话 · c 新建 Bot · e 编辑 · s 编辑 SOUL · p 暂停/恢复 · a 归档 · d 删除 · r 刷新 · Esc 返回",
        ),
    };
    let layout = crate::secondary::page_layout(state, area, 0);
    crate::secondary::draw_header(frame, state, &layout, &page);
    crate::secondary::draw_footer(frame, state, &layout, &page);
    let body = layout.content;
    if body.width == 0 || body.height == 0 {
        return;
    }
    if state.bots.group_dialog() {
        group::render_dialog(frame, body, state);
        return;
    }
    if state.bots.confirm_delete.is_some() {
        let target = state
            .bots
            .confirm_delete
            .as_deref()
            .unwrap_or("")
            .to_owned();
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

fn render_list(frame: &mut Frame, area: Rect, state: &mut AppState, theme: &crate::theme::Theme) {
    let mut lines: Vec<Line<'static>> = Vec::new();
    let mut hits = Vec::new();
    let mut focus = 0;
    if state.bots.len() == 0 {
        lines.push(Line::from(Span::styled(
            if state.bots.list_query.is_some() {
                tr(state, "Loading Bots…", "正在读取 Bot…")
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
                        " {}  [{} · {}]",
                        group.name,
                        tr(state, "Group", "群组"),
                        group.members.len()
                    ),
                    style,
                ));
                lines.push(Line::styled(
                    format!("    {}", group.id),
                    Style::default().fg(theme.text.muted),
                ));
                continue;
            }
        };
        let pending = bot
            .pending
            .iter()
            .filter(|item| item.state == BotInteractionState::Pending)
            .count();
        let marker = if pending > 0 {
            format!(" [{pending}!]")
        } else {
            String::new()
        };
        let line = lines.len();
        let marker = if bot.accessible_here {
            marker
        } else {
            format!("{marker} [remote]")
        };
        lines.push(Line::from(vec![Span::styled(
            format!(
                " {}  {}  {}{}",
                bot.name,
                lifecycle_label(state, bot.lifecycle),
                runtime_state_label(state, bot.runtime_state),
                marker
            ),
            style,
        )]));
        lines.push(Line::from(Span::styled(
            format!("    {}", bot.id),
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

fn render_detail(frame: &mut Frame, area: Rect, state: &AppState, theme: &crate::theme::Theme) {
    if let Some(group) = state.bots.selected_group() {
        group::render_detail(frame, area, state, group);
        return;
    }
    let Some(bot) = state.bots.selected_bot() else {
        frame.render_widget(Paragraph::new(""), area);
        return;
    };
    let mut lines = Vec::new();
    lines.push(Line::from(Span::styled(
        format!("{}  {}", bot.name, bot.id),
        Style::default()
            .fg(theme.accent.primary)
            .add_modifier(Modifier::BOLD),
    )));
    if !bot.description.is_empty() {
        lines.push(Line::from(bot.description.clone()));
    }
    lines.push(Line::from(format!(
        "{}: {}",
        tr(state, "Workspace", "工作空间"),
        bot.config.workspace
    )));
    lines.push(Line::from(format!(
        "{}: {}   {}: {}   {}: {}",
        tr(state, "Model", "模型"),
        bot.config
            .model
            .as_ref()
            .map(ToString::to_string)
            .unwrap_or_else(|| tr(state, "default", "默认").to_owned()),
        tr(state, "Permission", "权限"),
        bot.config.permission_mode.as_str(),
        tr(state, "Version", "版本"),
        bot.config_version
    )));
    let lifecycle = format!(
        "{} / {}",
        lifecycle_label(state, bot.lifecycle),
        runtime_state_label(state, bot.runtime_state)
    );
    lines.push(Line::from(format!(
        "{}: {lifecycle}",
        tr(state, "Lifecycle / Runtime", "生命周期 / 运行状态")
    )));
    if !bot.accessible_here {
        lines.push(Line::from(Span::styled(
            tr(
                state,
                "This runtime does not serve this Bot's workspace.",
                "当前 Runtime 不服务该 Bot 的工作空间。",
            ),
            Style::default().fg(theme.status.warning),
        )));
    }
    lines.push(Line::from(format!(
        "{}: {}",
        tr(state, "Tools", "工具"),
        list_text(&bot.config.allowed_tools)
    )));
    lines.push(Line::from(format!(
        "{}: {}   {}: {}",
        tr(state, "Skills", "Skills"),
        list_text(&bot.config.allowed_skills),
        "MCP",
        list_text(&bot.config.allowed_mcp)
    )));
    lines.push(Line::from(format!(
        "{}: {}   {}: {}",
        tr(state, "Knowledge read", "知识读"),
        list_text(&bot.config.knowledge_read),
        tr(state, "write", "写"),
        list_text(&bot.config.knowledge_write)
    )));
    lines.push(Line::from(format!(
        "SOUL: v{} {}",
        bot.soul_version,
        &bot.soul_sha256[..bot.soul_sha256.len().min(12)]
    )));
    if let Some(error) = &bot.soul_error {
        lines.push(Line::from(Span::styled(
            format!("SOUL integrity: {error}"),
            Style::default().fg(theme.status.error),
        )));
    }
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        format!("{} ({})", tr(state, "Sessions", "会话"), bot.sessions.len()),
        Style::default().add_modifier(Modifier::BOLD),
    )));
    if bot.sessions.is_empty() {
        lines.push(Line::from(Span::styled(
            tr(state, "  none yet", "  暂无"),
            Style::default().fg(theme.text.muted),
        )));
    }
    for (index, session) in bot.sessions.iter().enumerate() {
        let selected = index == state.bots.session_selected;
        let style = if selected {
            Style::default()
                .fg(theme.accent.primary)
                .add_modifier(Modifier::REVERSED)
        } else {
            Style::default().fg(theme.text.secondary)
        };
        let worker = match (&session.worker_id, &session.worker_title) {
            (Some(id), Some(title)) => format!(" [Worker {title} · {id}]"),
            (Some(id), None) => format!(" [Worker {id}]"),
            (None, _) => String::new(),
        };
        lines.push(Line::from(Span::styled(
            format!(
                "  {} {} {} pending={} archived={}{}",
                session.session_id,
                runtime_state_label(state, session.runtime_state),
                session.status,
                session.pending_count,
                session.archived,
                worker
            ),
            style,
        )));
    }
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        format!(
            "{} ({})",
            tr(state, "Pending / recent interactions", "待处理 / 最近事项"),
            bot.pending.len()
        ),
        Style::default().add_modifier(Modifier::BOLD),
    )));
    for item in bot.pending.iter().take(6) {
        let kind = match item.kind {
            BotInteractionKind::Approval => tr(state, "approval", "审批"),
            BotInteractionKind::Clarification => tr(state, "question", "提问"),
        };
        let state_label = interaction_label(state, item.state);
        lines.push(Line::from(format!(
            "  [{kind}] {state_label} · {} · {}",
            item.session_id,
            item.summary.replace('\n', " ")
        )));
    }
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        tr(
            state,
            "SOUL preview (press s to edit in external editor)",
            "SOUL 预览（按 s 用外部编辑器修改）",
        ),
        Style::default().fg(theme.text.muted),
    )));
    for line in bot.soul.lines().take(4) {
        lines.push(Line::from(Span::styled(
            format!("  {line}"),
            Style::default().fg(theme.text.secondary),
        )));
    }
    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), area);
}

fn render_form(frame: &mut Frame, area: Rect, state: &mut AppState) {
    let theme = state.theme.clone();
    let creating = state
        .bots
        .form
        .as_ref()
        .is_some_and(|form| form.editing.is_none());
    let page = crate::secondary::SecondaryPage {
        title: if creating {
            tr(state, "Create Bot", "新建 Bot")
        } else {
            tr(state, "Edit Bot", "编辑 Bot")
        },
        status: crate::secondary::main_status_spans(state, area.width as usize),
        hint: tr(
            state,
            "Tab/↑↓ move · type to edit · Ctrl+U clear field · Enter save · Esc cancel",
            "Tab/↑↓ 切换 · 输入编辑 · Ctrl+U 清空字段 · Enter 保存 · Esc 取消",
        ),
    };
    let layout = crate::secondary::page_layout(state, area, 0);
    crate::secondary::draw_header(frame, state, &layout, &page);
    crate::secondary::draw_footer(frame, state, &layout, &page);
    let body = layout.content;
    if body.width == 0 || body.height == 0 {
        return;
    }
    let Some(form) = state.bots.form.as_ref() else {
        return;
    };
    let mut lines = Vec::new();
    for (index, field) in form.fields.iter().enumerate() {
        let focused = index == form.focus;
        let style = if focused {
            Style::default()
                .fg(theme.accent.primary)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(theme.text.secondary)
        };
        let marker = if focused { "▸" } else { " " };
        lines.push(Line::from(Span::styled(
            format!(
                "{marker} {}: {}{}",
                tr(
                    state,
                    field.label,
                    match field.key {
                        "name" => "名称",
                        "description" => "职责",
                        "workspace" => "工作区（留空使用当前目录）",
                        "model" => "模型（留空沿用默认模型）",
                        "permission" => "权限（request_approval | assisted | full_access）",
                        "tools" => "可用工具（逗号分隔）",
                        "skills" => "可用技能（逗号分隔）",
                        "mcp" => "可用 MCP（逗号分隔）",
                        "knowledge_read" => "知识可读前缀（逗号分隔）",
                        "knowledge_write" => "知识可写前缀（逗号分隔）",
                        "soul" => "初始 SOUL（可选单行）",
                        _ => field.label,
                    }
                ),
                field.value,
                if focused { "▌" } else { "" }
            ),
            style,
        )));
    }
    if let Some(error) = &form.error {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            error.replace('\n', " "),
            Style::default().fg(theme.status.error),
        )));
    }
    if form.submitting {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            tr(state, "Saving…", "正在保存…"),
            Style::default().fg(theme.text.muted),
        )));
    }
    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), body);
}

fn list_text(items: &[String]) -> String {
    if items.is_empty() {
        "(none)".to_owned()
    } else {
        items.join(", ")
    }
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
