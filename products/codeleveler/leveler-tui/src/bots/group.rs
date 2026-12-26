//! Mixed group navigation, pinned to typed group and Bot IDs across refreshes.

use super::*;
use leveler_client_protocol::bot::{BotGroup, BotGroupMode, BotId};

#[derive(Debug, Clone, Copy)]
pub(super) enum Row {
    Bot(usize),
    Group(usize),
}

#[derive(Debug, Default)]
pub(super) struct GroupState {
    pub list: Vec<BotGroup>,
    rows: Vec<Row>,
    pub query: Option<CommandId>,
    pub opening: Option<(String, BotId)>,
    pub dialog: Option<Dialog>,
}

#[derive(Debug)]
pub(super) enum Dialog {
    Edit {
        original: Option<Box<BotGroup>>,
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
    History {
        group: Box<BotGroup>,
        offset: usize,
    },
}

impl BotsState {
    pub(crate) fn len(&self) -> usize {
        self.list.len() + self.groups.list.len()
    }
    pub(crate) fn group_dialog(&self) -> bool {
        self.groups.dialog.is_some()
    }
    pub(super) fn row(&self, i: usize) -> Row {
        self.groups.rows.get(i).copied().unwrap_or(Row::Bot(i))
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
    pub(super) fn session_count(&self) -> usize {
        self.selected_group()
            .map(|g| g.members.len())
            .or_else(|| self.selected_bot().map(|b| b.sessions.len()))
            .unwrap_or(0)
    }
    pub(super) fn reorder(&mut self) {
        let GroupState { rows, list, .. } = &mut self.groups;
        rows.clear();
        if list.is_empty() {
            return;
        }
        rows.extend((0..self.list.len()).map(Row::Bot));
        rows.extend((0..list.len()).map(Row::Group));
        rows.sort_by_key(|row| {
            std::cmp::Reverse(match row {
                Row::Bot(i) => &self.list[*i].updated_at,
                Row::Group(i) => &list[*i].created_at,
            })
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
            Some(Dialog::Edit { .. }) => (
                "↑↓ move · Space select · Enter save · Esc cancel",
                "↑↓ 移动 · 空格选成员 · Enter 保存 · Esc 取消",
            ),
            Some(Dialog::Dissolve { .. }) => ("y dissolve · Esc cancel", "y 解散 · Esc 取消"),
            Some(Dialog::History { .. }) => ("↑↓ scroll · Esc back", "↑↓ 滚动 · Esc 返回"),
            None if self.selected_group().is_some() => (
                "←→ member · Enter chat · h history · g new group · e edit · d dissolve · Esc back",
                "←→ 选成员 · Enter 对话 · h 群记录 · g 建群 · e 编辑 · d 解散 · Esc 返回",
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
    if let Some(id) = member {
        state.bots.session_selected = state
            .bots
            .selected_group()
            .and_then(|g| g.members.iter().position(|m| *m == id))
            .unwrap_or_default();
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
        if state.bots.groups.dialog.is_none() && !group.dissolved {
            state.bots.groups.dialog = Some(Dialog::History {
                group: Box::new(group),
                offset: 0,
            });
            return;
        }
        state.bots.groups.dialog = None;
    } else {
        return;
    }
    state.bots.groups.query = None;
    state.bots.error = None;
    let id = group.id.clone();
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
                    .filter(|b| {
                        b.accessible_here
                            && b.lifecycle == BotLifecycle::Active
                            && !members.contains(&b.id)
                    })
                    .map(|b| b.id.clone()),
            );
            state.bots.groups.dialog = Some(Dialog::Edit {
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
        KeyCode::Char('h') => {
            let group_id = group?.id.clone();
            Some(action_effect(state, BotRequest::GroupGet { group_id }))
        }
        KeyCode::Enter => {
            let g = group?;
            let group_id = g.id.clone();
            let member = g.members.get(state.bots.session_selected)?.clone();
            state.bots.groups.opening = Some((group_id.clone(), member.clone()));
            Some(chat_effect(
                state,
                BotRequest::GroupOpen { group_id, member },
            ))
        }
        _ => return None,
    };
    state.bots.groups.query = None;
    state.bots.list_query = None;
    state.bots.error = None;
    Some(effect.into_iter().collect())
}

pub(super) fn handle_dialog(state: &mut AppState, key: &KeyEvent) -> Vec<Effect> {
    if state.bots.action_query.is_some() {
        return vec![];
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
                    roles.retain(|id, _| members.contains(id));
                    BotRequest::GroupUpdate {
                        group_id: g.id.clone(),
                        expected_version: g.version,
                        name: name.trim().into(),
                        members: members.clone(),
                        roles,
                        mode: g.mode,
                        leader: g.leader.clone(),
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
    let mode = match g.mode {
        BotGroupMode::Manual => tr(state, "Manual", "按需唤醒"),
        BotGroupMode::Collaborative => tr(state, "Collaborative", "协作"),
        BotGroupMode::Leader => tr(state, "Leader", "负责人"),
    };
    let mut lines = vec![
        Line::from(format!("{} · v{} · {mode}", g.name, g.version)),
        Line::from(sharing_hint(state)),
        Line::from(tr(
            state,
            "← → Select recipient · Enter chat · h history",
            "← → 选择接收者 · Enter 对话 · h 群记录",
        )),
    ];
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
        let role = g.roles.get(id).map(String::as_str).unwrap_or_default();
        lines.push(Line::from(format!(
            "{mark} {lead}@{}  {role}  {id}",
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
    match dialog {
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
