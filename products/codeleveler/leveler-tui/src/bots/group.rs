//! Mixed group navigation, pinned to typed group and Bot IDs across refreshes.

use super::*;
use leveler_client_protocol::bot::{BotGroup, BotGroupMode, BotId, GroupBudgetLimits};

#[derive(Debug, Clone, Copy)]
pub(super) enum Row {
    Bot(usize),
    Group(usize),
}

#[derive(Debug, Default)]
pub(super) struct GroupState {
    pub list: Vec<BotGroup>,
    rows: Vec<Row>,
    pub order: std::collections::HashMap<String, String>,
    pub query: Option<CommandId>,
    pub opening: Option<(String, BotId)>,
    pub dialog: Option<Dialog>,
}

#[derive(Debug)]
pub(super) enum Dialog {
    Edit {
        original: Option<Box<BotGroup>>,
        settings: Option<Box<GroupSettings>>,
        request_id: CommandId,
        name: String,
        members: Vec<BotId>,
        choices: Vec<BotId>,
        focus: usize,
    },
    Dissolve {
        id: String,
        version: u64,
        name: String,
    },
    Pause(Box<BotGroup>),
    Handoffs {
        group: Box<BotGroup>,
        selected: usize,
    },
    History {
        group: Box<BotGroup>,
        offset: usize,
    },
}

impl BotsState {
    pub(crate) fn len(&self) -> usize {
        if self.destination.is_some() {
            self.list.len()
        } else {
            self.groups.rows.len()
        }
    }
    pub(crate) fn handoff_recipient(&self, worker_id: &str) -> Option<&str> {
        let current = match self.groups.dialog.as_ref() {
            Some(Dialog::Handoffs { group, .. }) => Some(group.as_ref()),
            _ => None,
        };
        current
            .into_iter()
            .chain(&self.groups.list)
            .flat_map(|g| &g.handoffs)
            .find(|item| item.worker_id.as_str() == worker_id)
            .map(|item| item.recipient.as_str())
    }
    pub(crate) fn group_dialog(&self) -> bool {
        self.groups.dialog.is_some()
    }
    pub(super) fn row(&self, i: usize) -> Row {
        if self.destination.is_some() {
            return Row::Bot(i);
        }
        self.groups
            .rows
            .get(i)
            .copied()
            .unwrap_or(Row::Bot(usize::MAX))
    }
    pub(super) fn row_id(&self, i: usize) -> Option<&str> {
        match self.row(i) {
            Row::Bot(index) => self.list.get(index).map(|b| b.id.as_str()),
            Row::Group(index) => self.groups.list.get(index).map(|g| g.id.as_str()),
        }
    }
    pub(super) fn selected_group(&self) -> Option<&BotGroup> {
        match self.row(self.selected) {
            Row::Group(i) => self.groups.list.get(i),
            Row::Bot(_) => None,
        }
    }
    pub(super) fn select_default_recipient(&mut self) {
        self.session_selected = self
            .selected_group()
            .and_then(|g| {
                g.members
                    .iter()
                    .position(|id| Some(id) == g.leader.as_ref())
            })
            .unwrap_or_default();
    }
    pub(super) fn session_count(&self) -> usize {
        self.selected_group()
            .map(|g| g.members.len())
            .or_else(|| self.selected_bot().map(|b| b.sessions.len()))
            .unwrap_or(0)
    }
    pub(super) fn reorder(&mut self) {
        use navigation::Filter;
        let filter = self.nav.filter;
        let query = self.nav.search.text().trim().to_lowercase();
        let ids: std::collections::HashSet<String> = if filter == Filter::Attention {
            attention::counts(self)
                .keys()
                .map(|id| id.to_string())
                .collect()
        } else {
            Default::default()
        };
        let GroupState {
            rows, list, order, ..
        } = &mut self.groups;
        rows.clear();
        // Keep the first ordering timestamp for the lifetime of this open
        // directory. A background edit or Worker must not move a row.
        for (i, bot) in self.list.iter().enumerate() {
            order
                .entry(bot.id.to_string())
                .or_insert_with(|| bot.updated_at.clone());
            if filter != Filter::Groups
                && (filter != Filter::Attention || ids.contains(bot.id.as_str()))
                && (query.is_empty()
                    || bot.name.to_lowercase().contains(&query)
                    || bot.description.to_lowercase().contains(&query))
            {
                rows.push(Row::Bot(i));
            }
        }
        for (i, group) in list.iter().enumerate() {
            order
                .entry(group.id.clone())
                .or_insert_with(|| group.created_at.clone());
            if filter != Filter::Bots
                && (filter != Filter::Attention || ids.contains(&group.id))
                && (query.is_empty() || group.name.to_lowercase().contains(&query))
            {
                rows.push(Row::Group(i));
            }
        }
        rows.sort_by_key(|row| {
            let id = match row {
                Row::Bot(i) => self.list[*i].id.as_str(),
                Row::Group(i) => list[*i].id.as_str(),
            };
            (std::cmp::Reverse(&order[id]), id)
        });
    }
    pub(super) fn clear_group_request(&mut self, id: &CommandId) {
        if self.groups.query.as_ref() == Some(id) {
            self.groups.query = None;
        }
        if self.chat_query.as_ref() == Some(id) && self.groups.opening.take().is_some() {
            self.chat_query = None;
        }
    }
    fn member_name<'a>(&'a self, id: &'a BotId) -> &'a str {
        self.list
            .iter()
            .find(|b| b.id == *id)
            .map(|b| b.name.as_str())
            .unwrap_or(id.as_str())
    }
    pub(crate) fn group_hint(&self, zh: bool) -> Option<&'static str> {
        let pair = match self.groups.dialog {
            Some(Dialog::Edit {
                original: Some(_), ..
            }) => (
                "F2 settings · Space choose · Enter save · Esc cancel",
                "F2 设置 · 空格选择 · Enter 保存 · Esc 取消",
            ),
            Some(Dialog::Edit { .. }) => (
                "↑↓ move · Space select · Enter save · Esc cancel",
                "↑↓ 移动 · 空格选成员 · Enter 保存 · Esc 取消",
            ),
            Some(Dialog::Dissolve { .. }) => ("y dissolve · Esc cancel", "y 解散 · Esc 取消"),
            Some(Dialog::Pause(_)) => ("y switch to manual · Esc cancel", "y 改为手动 · Esc 取消"),
            Some(Dialog::Handoffs { .. }) => (
                "↑↓ select · t task · w Worker · r refresh · Esc back",
                "↑↓ 选择 · t 任务 · w Worker · r 刷新 · Esc 返回",
            ),
            Some(Dialog::History { .. }) => ("↑↓ scroll · Esc back", "↑↓ 滚动 · Esc 返回"),
            None if self.selected_group().is_some() => (
                "←→ member · Enter chat · h history · w handoffs · p stop handoffs · g new group · e edit · d dissolve · Esc back",
                "←→ 选成员 · Enter 对话 · h 群记录 · w 协作 · p 停止派遣 · g 建群 · e 编辑 · d 解散 · Esc 返回",
            ),
            _ => return None,
        };
        Some(if zh { pair.1 } else { pair.0 })
    }
}

pub(super) fn apply_list(state: &mut AppState, groups: Vec<BotGroup>) {
    let id = state.bots.row_id(state.bots.selected).map(str::to_owned);
    let member = state
        .bots
        .selected_group()
        .and_then(|g| g.members.get(state.bots.session_selected))
        .cloned();
    state.bots.groups.query = None;
    state.bots.groups.list = groups;
    state.bots.reorder();
    if let Some(id) = id {
        select_by_id(state, &id)
    }
    if let Some(group) = state.bots.selected_group() {
        if let Some(i) = group
            .members
            .iter()
            .position(|m| Some(m) == member.as_ref())
        {
            state.bots.session_selected = i;
        } else {
            state.bots.select_default_recipient();
        }
    }
    clamp_selection(state);
}

pub(super) fn apply(state: &mut AppState, id: &CommandId, group: BotGroup) {
    if state.bots.chat_query.as_ref() == Some(id) {
        state.bots.chat_query = None;
        let Some((target, member)) = state.bots.groups.opening.take() else {
            return;
        };
        if group.id != target
            || group.dissolved
            || !group.members.contains(&member)
            || !group.sessions.contains_key(&member)
        {
            state.bots.error =
                Some(tr(state, "Group session unavailable", "群组会话不可用").into());
            return;
        }
        state.bots.pending_open = group.sessions.get(&member).cloned();
        state.active_screen = Screen::Conversation;
        state.screen_scroll = 0;
    } else if state.bots.action_query.as_ref() == Some(id) {
        state.bots.action_query = None;
        let target = match &mut state.bots.groups.dialog {
            Some(Dialog::History { group, .. }) => Some(group),
            Some(Dialog::Handoffs {
                group: current,
                selected,
            }) => {
                if let Some(previous) = current.handoffs.get(*selected) {
                    *selected = group
                        .handoffs
                        .iter()
                        .position(|h| h.worker_id == previous.worker_id)
                        .unwrap_or_default();
                }
                Some(current)
            }
            _ => None,
        };
        if let Some(current) = target {
            if group.id != current.id || group.dissolved {
                state.bots.groups.dialog = None;
                state.bots.error = Some(tr(state, "Group unavailable", "群组不可用").into());
                return;
            }
            **current = group;
            state.bots.error = None;
            return;
        }
        state.bots.groups.dialog = None;
    } else {
        return;
    }
    state.bots.groups.query = None;
    state.bots.error = None;
    let id = group.id.clone();
    if !state.bots.groups.list.iter().any(|g| g.id == id) {
        state.bots.nav = Default::default();
    }
    state.bots.groups.list.retain(|g| g.id != id);
    if !group.dissolved {
        state.bots.groups.list.push(group);
    }
    state.bots.reorder();
    select_by_id(state, &id);
    clamp_selection(state);
}

pub(super) fn handle_key(state: &mut AppState, key: &KeyEvent) -> Option<Vec<Effect>> {
    if state.bots.action_query.is_some() || state.bots.chat_query.is_some() {
        return Some(vec![]);
    }
    let group = state.bots.selected_group();
    let effect = match key.code {
        KeyCode::Char('g') | KeyCode::Char('e')
            if key.code == KeyCode::Char('g') || group.is_some() =>
        {
            let original = if key.code == KeyCode::Char('e') {
                group.cloned().map(Box::new)
            } else {
                None
            };
            let members = original
                .as_ref()
                .map(|g| g.members.clone())
                .unwrap_or_default();
            let name = original
                .as_ref()
                .map(|g| g.name.clone())
                .unwrap_or_default();
            let mut choices = members.clone();
            choices.extend(
                state
                    .bots
                    .list
                    .iter()
                    .filter(|b| b.lifecycle == BotLifecycle::Active && !members.contains(&b.id))
                    .map(|b| b.id.clone()),
            );
            state.bots.groups.dialog = Some(Dialog::Edit {
                settings: original.as_deref().map(GroupSettings::new).map(Box::new),
                original,
                request_id: CommandId::generate(),
                name,
                members,
                choices,
                focus: 0,
            });
            None
        }
        KeyCode::Char('d') => {
            let g = group?;
            state.bots.groups.dialog = Some(Dialog::Dissolve {
                id: g.id.clone(),
                version: g.version,
                name: g.name.clone(),
            });
            None
        }
        KeyCode::Char('p') => {
            let g = group?;
            if g.mode == BotGroupMode::Manual {
                state.bots.notice =
                    Some(tr(state, "Already in manual mode", "当前已是手动模式").into());
            } else {
                state.bots.groups.dialog = Some(Dialog::Pause(Box::new(g.clone())));
            }
            None
        }
        KeyCode::Char('h' | 'w') => {
            let group = Box::new(group?.clone());
            let read = group_read(&group, &state.session_id, state.repository.as_deref());
            state.bots.groups.dialog = Some(if key.code == KeyCode::Char('w') {
                Dialog::Handoffs { group, selected: 0 }
            } else {
                Dialog::History { group, offset: 0 }
            });
            Some(action_effect(state, read))
        }
        KeyCode::Enter => {
            let g = group?;
            let group_id = g.id.clone();
            let member = g.members.get(state.bots.session_selected)?.clone();
            state.bots.groups.opening = Some((group_id.clone(), member.clone()));
            Some(chat_effect(
                state,
                BotRequest::GroupOpen {
                    group_id,
                    member,
                    conversation_id: state.bots.conversation.clone(),
                    placement: if state.bots.conversation.is_some() {
                        None
                    } else {
                        Some(crate::bots::host_placement(state))
                    },
                    new_conversation: false,
                },
            ))
        }
        _ => return None,
    };
    state.bots.groups.query = None;
    state.bots.list_query = None;
    state.bots.error = None;
    Some(effect.into_iter().collect())
}

fn group_read(
    group: &BotGroup,
    session_id: &leveler_core::SessionId,
    workspace: Option<&str>,
) -> BotRequest {
    let group_id = group.id.clone();
    if let Some(conversation) = group.conversations.iter().find(|c| {
        c.workspace.as_deref() == workspace
            && c.member_sessions.values().any(|sid| sid == session_id)
    }) {
        return BotRequest::GroupConversationGet {
            group_id,
            conversation_id: conversation.id.clone(),
        };
    }
    BotRequest::GroupGet { group_id }
}

pub(super) fn handle_dialog(state: &mut AppState, key: &KeyEvent) -> Vec<Effect> {
    if state.bots.action_query.is_some() {
        return vec![];
    }
    if let Some(Dialog::Edit {
        original: Some(group),
        settings: Some(settings),
        members,
        ..
    }) = &mut state.bots.groups.dialog
    {
        if key.code == KeyCode::F(2) {
            settings.focus = if settings.focus.is_some() {
                None
            } else {
                Some(0)
            };
            return vec![];
        }
        if settings.focus.is_some() && key.code != KeyCode::Enter && key.code != KeyCode::Esc {
            settings.key(group, members, key);
            return vec![];
        }
    }
    if key.code == KeyCode::Esc {
        back(state);
        state.bots.error = None;
        return vec![];
    }
    let Some(dialog) = state.bots.groups.dialog.as_mut() else {
        return vec![];
    };
    let mut request = None;
    match dialog {
        Dialog::Pause(group) => match key.code {
            KeyCode::Char('y' | 'Y') => {
                request = Some(BotRequest::GroupUpdate {
                    group_id: group.id.clone(),
                    expected_version: group.version,
                    name: group.name.clone(),
                    members: group.members.clone(),
                    roles: group.roles.clone(),
                    mode: BotGroupMode::Manual,
                    leader: None,
                    budget: None,
                    clear_budget: false,
                });
            }
            KeyCode::Char('n' | 'N') => back(state),
            _ => {}
        },
        Dialog::Handoffs { group, selected } => match key.code {
            KeyCode::Up => *selected = selected.saturating_sub(1),
            KeyCode::Down => {
                *selected = (*selected + 1).min(group.handoffs.len().saturating_sub(1))
            }
            KeyCode::Char('r') => {
                state.bots.error = None;
                request = Some(group_read(
                    group,
                    &state.session_id,
                    state.repository.as_deref(),
                ));
            }
            KeyCode::Char('t' | 'w') if state.bots.error.is_none() => {
                let Some(item) = group.handoffs.get(*selected).cloned() else {
                    return vec![];
                };
                // The sender owns the root task and the delegated Worker.
                return if key.code == KeyCode::Char('t') {
                    crate::bot_work::open_tasks(state, item.sender.to_string(), Some(item.task_id))
                } else {
                    crate::bot_work::open_workers(
                        state,
                        item.sender.to_string(),
                        Some(item.worker_id),
                    )
                };
            }
            _ => {}
        },
        Dialog::History { offset, .. } => match key.code {
            KeyCode::Up => *offset = offset.saturating_add(1),
            KeyCode::Down => *offset = offset.saturating_sub(1),
            _ => {}
        },
        Dialog::Dissolve { id, version, .. } => match key.code {
            KeyCode::Char('y' | 'Y') => {
                request = Some(BotRequest::GroupDissolve {
                    group_id: id.clone(),
                    expected_version: *version,
                })
            }
            KeyCode::Char('n' | 'N') => back(state),
            _ => {}
        },
        Dialog::Edit {
            original,
            settings,
            request_id,
            name,
            members,
            choices,
            focus,
        } => match key.code {
            KeyCode::Up | KeyCode::BackTab => {
                *focus = (*focus + choices.len()) % (choices.len() + 1)
            }
            KeyCode::Down | KeyCode::Tab => *focus = (*focus + 1) % (choices.len() + 1),
            KeyCode::Backspace if *focus == 0 => {
                name.pop();
            }
            KeyCode::Char(' ') if *focus > 0 => {
                let id = &choices[*focus - 1];
                if members.contains(id) {
                    members.retain(|m| m != id);
                } else {
                    members.push(id.clone())
                }
            }
            KeyCode::Char(c) if *focus == 0 && !key.modifiers.contains(KeyModifiers::CONTROL) => {
                name.push(c)
            }
            KeyCode::Enter => {
                if name.trim().is_empty() || !(2..=12).contains(&members.len()) {
                    state.bots.error = Some(
                        tr(
                            state,
                            "Enter a name and choose 2–12 members",
                            "请填写群名并选择 2–12 位成员",
                        )
                        .to_owned(),
                    );
                    return vec![];
                }
                request = Some(if let Some(g) = original {
                    let mut roles = g.roles.clone();
                    roles.retain(|id, role| members.contains(id) && !role.trim().is_empty());
                    if g.mode == BotGroupMode::Leader
                        && !g.leader.as_ref().is_some_and(|id| members.contains(id))
                    {
                        state.bots.error = Some(
                            tr(
                                state,
                                "Choose a leader in F2 settings",
                                "请按 F2 明确选择负责人",
                            )
                            .into(),
                        );
                        return vec![];
                    }
                    let Some(limits) = settings.as_ref().and_then(|s| s.limits()) else {
                        state.bots.error = Some(
                            tr(
                                state,
                                "Use whole numbers for limits or leave blank",
                                "预算请输入正整数或留空",
                            )
                            .into(),
                        );
                        return vec![];
                    };
                    let clear_budget = limits.is_unset() && g.budget.is_some();
                    let budget = (!limits.is_unset() && Some(&limits) != g.budget.as_ref())
                        .then_some(limits);
                    BotRequest::GroupUpdate {
                        group_id: g.id.clone(),
                        expected_version: g.version,
                        name: name.trim().into(),
                        members: members.clone(),
                        roles,
                        mode: g.mode,
                        leader: g.leader.clone(),
                        budget,
                        clear_budget,
                    }
                } else {
                    BotRequest::GroupCreate {
                        request_id: request_id.clone(),
                        name: name.trim().into(),
                        members: members.clone(),
                    }
                });
            }
            _ => {}
        },
    }
    request
        .map(|r| action_effect(state, r))
        .into_iter()
        .collect()
}

fn sharing_hint(state: &AppState) -> &'static str {
    tr(
        state,
        "Shared messages · Separate private chats",
        "群消息向成员共享，私聊独立",
    )
}

pub(super) fn render_detail(frame: &mut Frame, area: Rect, state: &AppState, g: &BotGroup) {
    let mode = mode_label(state, g.mode);
    let mut lines = vec![
        Line::from(format!("{} · v{} · {mode}", g.name, g.version)),
        Line::from(sharing_hint(state)),
        Line::from(tr(
            state,
            "← → Select recipient · Enter chat · h history",
            "← → 选择接收者 · Enter 对话 · h 群记录",
        )),
    ];
    // Keep the selected ID visible even when the role or a duplicate name fills the row.
    if let Some(id) = g.members.get(state.bots.session_selected) {
        lines.extend(
            crate::render::wrap(&format!("ID  {id}"), area.width.max(1) as usize)
                .into_iter()
                .map(Line::from),
        );
    }
    lines.extend(
        attention::preview(state, &g.id)
            .into_iter()
            .take((area.height as usize).saturating_sub(lines.len() + 2)),
    );
    let visible = (area.height as usize).saturating_sub(lines.len());
    let first = (state.bots.session_selected + 1).saturating_sub(visible);
    for (i, id) in g.members.iter().enumerate().skip(first) {
        let mark = if i == state.bots.session_selected {
            "›"
        } else {
            " "
        };
        let lead = if g.leader.as_ref() == Some(id) {
            "★"
        } else {
            ""
        };
        let bot = state.bots.list.iter().find(|b| &b.id == id);
        let role = g
            .roles
            .get(id)
            .filter(|s| !s.trim().is_empty())
            .map(String::as_str)
            .or_else(|| bot.map(|b| b.description.as_str()))
            .unwrap_or_default();
        let status = match bot {
            Some(b) if b.lifecycle != BotLifecycle::Active => lifecycle_label(state, b.lifecycle),
            Some(b) => match g.sessions.get(id) {
                None => tr(state, "No chat", "尚未对话"),
                Some(sid) => runtime_state_label(
                    state,
                    b.sessions
                        .iter()
                        .find(|s| s.session_id == *sid)
                        .map(|s| s.runtime_state)
                        .unwrap_or(BotRuntimeState::Unknown),
                ),
            },
            None => tr(state, "Unavailable", "不可用"),
        };
        lines.push(Line::from(format!(
            "{mark} {lead}@{}  [{status}]  {role}",
            state.bots.member_name(id)
        )));
    }
    frame.render_widget(Paragraph::new(lines), area);
}

pub(super) fn render_dialog(frame: &mut Frame, area: Rect, state: &mut AppState) {
    let Some(dialog) = state.bots.groups.dialog.as_ref() else {
        return;
    };
    let mut lines = vec![];
    if state.bots.action_query.is_some()
        && matches!(dialog, Dialog::Handoffs { .. } | Dialog::History { .. })
    {
        frame.render_widget(Paragraph::new(tr(state, "Loading…", "读取中…")), area);
        return;
    }
    match dialog {
        Dialog::Pause(group) => {
            lines.push(Line::from(format!("{} · v{}", group.name, group.version)));
            lines.push(Line::from(tr(
                state,
                "Switch to manual mode and clear the leader?",
                "切换到手动模式并清除负责人？",
            )));
            lines.push(Line::from(tr(
                state,
                "Request cancellation of active handoffs except takeovers.",
                "将请求取消进行中的协作，已接管的 Worker 除外。",
            )));
        }
        Dialog::Handoffs { group, selected } => {
            lines.push(Line::from(format!(
                "{} · {}",
                tr(state, "Recent handoffs", "最近协作"),
                group.name
            )));
            if let Some(item) = group.handoffs.get(*selected) {
                lines.push(Line::from(format!(
                    "{} / {} · {}",
                    selected + 1,
                    group.handoffs.len(),
                    crate::bot_work::worker_label(state, item.state)
                )));
                lines.push(Line::from(format!(
                    "{} @{}  {}",
                    tr(state, "From", "发起"),
                    state.bots.member_name(&item.sender),
                    item.sender
                )));
                lines.push(Line::from(format!(
                    "{} @{}  {}",
                    tr(state, "To", "接收"),
                    state.bots.member_name(&item.recipient),
                    item.recipient
                )));
                lines.push(Line::from(format!(
                    "t  {}  {}",
                    tr(state, "Task", "任务"),
                    item.task_id
                )));
                lines.push(Line::from(format!("w  Worker  {}", item.worker_id)));
                if let Some(base) = &item.base_commit {
                    lines.push(Line::from(format!(
                        "{}  {base}",
                        tr(state, "Base commit", "起始提交")
                    )));
                }
                if let Some(task) = group.task_usage.iter().find(|u| u.task_id == item.task_id) {
                    let usage = &task.usage;
                    let budget = task.budget.as_ref();
                    let heading = if task.exhausted {
                        tr(state, "Task budget exhausted", "任务预算耗尽")
                    } else {
                        tr(state, "Task usage", "任务用量")
                    };
                    if let Some(budget) = budget {
                        let requests = budget
                            .max_model_requests
                            .map(|cap| format!("{}/{}", usage.requests, cap))
                            .unwrap_or_else(|| usage.requests.to_string());
                        let duration = budget
                            .max_duration_secs
                            .map(|cap| format!("{}s/{}s", task.elapsed_secs, cap))
                            .unwrap_or_else(|| format!("{}s", task.elapsed_secs));
                        lines.push(Line::from(format!(
                            "{heading} · {} {requests} · {duration}",
                            tr(state, "requests", "请求"),
                        )));
                        let tokens = budget
                            .max_model_tokens
                            .map(|cap| cap.to_string())
                            .unwrap_or_else(|| tr(state, "unset", "未设").to_owned());
                        lines.push(Line::from(format!(
                            "{} {} · {} {} · {} {} · {} {}",
                            tr(state, "Input", "输入"),
                            usage.input_tokens,
                            tr(state, "cached", "缓存"),
                            usage.cached_input_tokens,
                            tr(state, "output", "输出"),
                            usage.output_tokens,
                            tr(state, "token limit", "Token 阈值"),
                            tokens
                        )));
                    } else {
                        lines.push(Line::from(format!(
                            "{heading} · {} {} · {} {}s · {} {}",
                            tr(state, "requests", "请求"),
                            usage.requests,
                            tr(state, "active", "有效执行"),
                            task.elapsed_secs,
                            tr(state, "explicit budget", "显式预算"),
                            tr(state, "none", "未设置"),
                        )));
                        lines.push(Line::from(format!(
                            "{} {} · {} {} · {} {}",
                            tr(state, "Input", "输入"),
                            usage.input_tokens,
                            tr(state, "cached", "缓存"),
                            usage.cached_input_tokens,
                            tr(state, "output", "输出"),
                            usage.output_tokens,
                        )));
                    }
                    if !task.exhausted_dimensions.is_empty() {
                        let dims: Vec<String> = task
                            .exhausted_dimensions
                            .iter()
                            .map(|dimension| dimension.as_str().to_owned())
                            .collect();
                        lines.push(Line::from(format!(
                            "{} {}",
                            tr(state, "Exhausted dimensions", "耗尽维度"),
                            dims.join(", ")
                        )));
                    }
                    lines.push(Line::from(format!(
                        "Workers {} · {} {} · {} {}",
                        task.workers,
                        tr(state, "active", "活跃"),
                        task.active_workers,
                        tr(state, "handoffs", "协作"),
                        task.handoffs
                    )));
                    if usage.estimated_tokens > 0
                        || usage.unmeasured_requests > 0
                        || usage.unknown_requests > 0
                    {
                        lines.push(Line::from(format!(
                            "{} · {} {} · {} {} · {} {}",
                            tr(state, "Usage incomplete", "用量不完整"),
                            usage.estimated_tokens,
                            tr(state, "estimated tokens", "估算 Token"),
                            usage.unmeasured_requests,
                            tr(state, "unmeasured requests", "未报告请求"),
                            usage.unknown_requests,
                            tr(state, "unknown requests", "未知请求"),
                        )));
                    }
                    lines.push(Line::from(tr(
                        state,
                        "Observed usage. In-flight calls may exceed thresholds.",
                        "按已观测用量结算，在途请求可能超出阈值。",
                    )));
                }
            } else if state.bots.error.is_none() {
                lines.push(Line::from(tr(state, "No handoffs yet", "暂无协作")));
            }
        }
        Dialog::Dissolve { name, .. } => lines.push(Line::from(format!(
            "{} {name} · {}",
            tr(state, "Dissolve group", "解散群组"),
            tr(
                state,
                "Bots are kept. Press y to confirm.",
                "将保留成员 Bot。按 y 确认。"
            )
        ))),
        Dialog::History { group, offset } => {
            lines.push(Line::from(format!(
                "{} · {}",
                group.name,
                tr(state, "Recent messages", "最近群消息")
            )));
            let height = area.height.saturating_sub(1) as usize;
            let mut rows = Vec::new();
            for msg in &group.messages {
                let sender = if msg.from_user {
                    tr(state, "You → ", "我 → ")
                } else {
                    ""
                };
                let text = format!(
                    "{sender}@{}  {}",
                    state.bots.member_name(&msg.member),
                    msg.text
                );
                rows.extend(crate::render::wrap(&text, area.width as usize));
            }
            if rows.is_empty() {
                lines.push(Line::from(tr(state, "No messages yet", "暂无群消息")))
            }
            let scroll = (*offset).min(rows.len().saturating_sub(height));
            let start = rows.len().saturating_sub(scroll + height);
            lines.extend(rows.into_iter().skip(start).take(height).map(Line::from));
            if let Some(Dialog::History { offset, .. }) = &mut state.bots.groups.dialog {
                *offset = scroll;
            }
        }
        Dialog::Edit {
            original: Some(group),
            settings: Some(settings),
            members,
            ..
        } if settings.focus.is_some() => {
            lines = settings.render(state, area, group, members, settings.focus.unwrap());
        }
        Dialog::Edit {
            original,
            name,
            members,
            choices,
            focus,
            ..
        } => {
            let title = if original.is_some() {
                tr(state, "Edit group", "编辑群组")
            } else {
                tr(state, "New group", "新建群组")
            };
            let mark = if *focus == 0 { "▏" } else { "" };
            lines.push(Line::from(format!("{title} · {name}{mark}")));
            lines.push(Line::from(format!(
                "{} · {} / 12",
                tr(state, "Choose at least two members", "至少选择两位成员"),
                members.len()
            )));
            lines.push(Line::from(sharing_hint(state)));
            let height = area.height.saturating_sub(4) as usize;
            for (i, id) in choices
                .iter()
                .enumerate()
                .skip(focus.saturating_sub(height))
                .take(height)
            {
                let mark = if *focus == i + 1 { "›" } else { " " };
                let check = if members.contains(id) { "x" } else { " " };
                lines.push(Line::from(format!(
                    "{mark} [{check}] {}  {id}",
                    state.bots.member_name(id)
                )));
            }
        }
    }
    if let Some(error) = &state.bots.error {
        lines.push(Line::styled(
            error.clone(),
            Style::default().fg(state.theme.status.error),
        ));
    }
    frame.render_widget(Paragraph::new(lines), area);
}

pub(super) fn insert_text(state: &mut AppState, text: &str) {
    if state.bots.action_query.is_some() {
        return;
    }
    let Some(Dialog::Edit {
        name,
        focus,
        settings,
        original,
        members,
        ..
    }) = &mut state.bots.groups.dialog
    else {
        return;
    };
    let text = text.replace(['\n', '\r'], " ");
    if let (Some(settings), Some(group)) = (settings, original)
        && settings.focus.is_some()
    {
        if let Some(input) = settings.text(group, members) {
            input.push_str(&text);
        }
    } else if *focus == 0 {
        name.push_str(&text);
    }
}

// GroupCreate takes only a name and members. Once the Host has allocated
// an ID, all optional settings use one version-checked GroupUpdate.
#[derive(Debug)]
pub(super) struct GroupSettings {
    focus: Option<usize>,
    budget: [String; 3],
}

impl GroupSettings {
    fn new(group: &BotGroup) -> Self {
        let b = group.budget.clone().unwrap_or_default();
        Self {
            focus: None,
            budget: [
                b.max_model_requests
                    .map(|v| v.to_string())
                    .unwrap_or_default(),
                b.max_model_tokens
                    .map(|v| v.to_string())
                    .unwrap_or_default(),
                b.max_duration_secs
                    .map(|v| v.to_string())
                    .unwrap_or_default(),
            ],
        }
    }
    fn limits(&self) -> Option<GroupBudgetLimits> {
        fn number<T: std::str::FromStr>(s: &str) -> Option<Option<T>> {
            if s.is_empty() {
                Some(None)
            } else {
                s.parse().ok().map(Some)
            }
        }
        Some(GroupBudgetLimits {
            max_model_requests: number(&self.budget[0])?,
            max_model_tokens: number(&self.budget[1])?,
            max_duration_secs: number(&self.budget[2])?,
        })
    }
    fn text<'a>(&'a mut self, g: &'a mut BotGroup, members: &[BotId]) -> Option<&'a mut String> {
        match self.focus? {
            0 | 1 => None,
            i @ 2..=4 => self.budget.get_mut(i - 2),
            i => Some(g.roles.entry(members.get(i - 5)?.clone()).or_default()),
        }
    }
    fn key(&mut self, group: &mut BotGroup, members: &[BotId], key: &KeyEvent) {
        let Some(i) = self.focus else { return };
        let n = members.len() + 5;
        match key.code {
            KeyCode::Down | KeyCode::Tab => self.focus = Some((i + 1) % n),
            KeyCode::Up | KeyCode::BackTab => self.focus = Some((i + n - 1) % n),
            KeyCode::Char(' ') if i == 0 => {
                group.mode = match group.mode {
                    BotGroupMode::Manual => BotGroupMode::Collaborative,
                    BotGroupMode::Collaborative => BotGroupMode::Leader,
                    BotGroupMode::Leader => BotGroupMode::Manual,
                };
                group.leader = None;
            }
            KeyCode::Char(' ') if i == 1 && group.mode == BotGroupMode::Leader => {
                let next = members
                    .iter()
                    .position(|id| Some(id) == group.leader.as_ref())
                    .map_or(0, |v| v + 1);
                group.leader = members.get(next).or_else(|| members.first()).cloned();
            }
            _ => {
                if let Some(field) = self.text(group, members) {
                    match key.code {
                        KeyCode::Backspace => {
                            field.pop();
                        }
                        KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                            field.clear()
                        }
                        KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                            field.push(c)
                        }
                        _ => {}
                    }
                }
            }
        }
    }
    fn render(
        &self,
        state: &AppState,
        area: Rect,
        group: &BotGroup,
        members: &[BotId],
        focus: usize,
    ) -> Vec<Line<'static>> {
        let mut rows = vec![
            format!(
                "{}  {}",
                tr(state, "Mode", "协作模式"),
                mode_label(state, group.mode)
            ),
            format!(
                "{}  {}",
                tr(state, "Leader", "负责人"),
                group
                    .leader
                    .as_ref()
                    .map(|id| state.bots.member_name(id))
                    .unwrap_or("—")
            ),
        ];
        for (label, value) in [
            tr(state, "Request limit", "请求阈值"),
            tr(state, "Token threshold", "Token 阈值"),
            tr(state, "Active seconds", "执行秒数"),
        ]
        .iter()
        .zip(&self.budget)
        {
            rows.push(format!(
                "{label}  {}",
                if value.is_empty() {
                    tr(state, "Not set", "未设置")
                } else {
                    value
                }
            ));
        }
        rows.extend(members.iter().map(|id| {
            format!(
                "{} @{}  {}",
                tr(state, "Role", "角色"),
                state.bots.member_name(id),
                group.roles.get(id).map_or("", String::as_str)
            )
        }));
        let height = (area.height as usize).saturating_sub(2).max(1);
        let mut lines = vec![Line::from(tr(
            state,
            "Space cycles settings · Blank limits remove the corresponding cap",
            "空格切换模式与负责人 · 留空清除对应预算",
        ))];
        for (i, text) in rows
            .into_iter()
            .enumerate()
            .skip((focus + 1).saturating_sub(height))
            .take(height)
        {
            lines.push(Line::from(format!(
                "{} {text}",
                if focus == i { "›" } else { " " }
            )));
        }
        lines
    }
}

pub(super) fn mode_label(state: &AppState, mode: BotGroupMode) -> &'static str {
    match mode {
        BotGroupMode::Manual => tr(state, "Manual", "手动指定"),
        BotGroupMode::Collaborative => tr(state, "Collaborative", "自主协作"),
        BotGroupMode::Leader => tr(state, "Leader", "负责人协调"),
    }
}
