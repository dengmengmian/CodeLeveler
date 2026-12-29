//! Read the Host projection as-is. The only local state is the user's cursor and scope.
use super::*;
use leveler_client_protocol::bot::{BotAttentionItem, BotAttentionKind};
use leveler_client_protocol::bot_work::{BotTaskId, BotWorkerId};
use std::collections::{HashMap, HashSet};

#[derive(Debug)]
pub(super) struct Inbox {
    scope: Option<String>,
    key: Option<String>,
    scroll: usize,
}

type Entry<'a> = (&'a BotView, &'a BotAttentionItem);

fn owner<'a>((bot, item): Entry<'a>) -> &'a str {
    item.group_id.as_deref().unwrap_or(bot.id.as_str())
}

fn entries<'a>(bots: &'a BotsState, scope: Option<&str>) -> Vec<Entry<'a>> {
    let mut seen = HashSet::new();
    bots.list
        .iter()
        .flat_map(|bot| bot.attention.iter().flatten().map(move |item| (bot, item)))
        .filter(|&e| scope.is_none_or(|id| id == owner(e)) && seen.insert(&e.1.key))
        .collect()
}

pub(super) fn counts(bots: &BotsState) -> HashMap<&str, usize> {
    let mut counts = HashMap::new();
    for e in entries(bots, None) {
        *counts.entry(owner(e)).or_default() += 1;
    }
    counts
}

fn partial(bots: &BotsState) -> bool {
    bots.stale || bots.list.iter().any(|b| b.attention.is_none())
}

pub(super) fn badge(state: &AppState) -> Option<String> {
    let n = entries(&state.bots, None).len();
    let unknown = partial(&state.bots) || !state.runtime_connected;
    if n == 0 && !unknown {
        return None;
    }
    let count = match (n, unknown) {
        (0, true) => "?".to_owned(),
        (n, true) => format!("{n}+"),
        (n, false) => n.to_string(),
    };
    Some(format!("{} {count}", tr(state, "Needs You", "待我处理")))
}

// Keep technical envelopes out of the preview. The original request stays
// in its session and navigation continues to use only typed Host IDs.
pub(super) fn display_text(value: &str) -> Option<String> {
    let text = value.trim();
    if text.is_empty()
        || text.starts_with("[bot-event:")
        || text.starts_with("[BOT INTERNAL EVENT]")
        || text
            .split_once('{')
            .is_some_and(|(_, v)| v.trim_start().starts_with('"'))
        || text.as_bytes().windows(36).any(|w| {
            w[8] == b'-'
                && w.iter().enumerate().all(|(i, c)| {
                    if matches!(i, 8 | 13 | 18 | 23) {
                        *c == b'-'
                    } else {
                        c.is_ascii_hexdigit()
                    }
                })
        })
    {
        return None;
    }
    Some(crate::render::text::sanitize_ui_text(
        &leveler_core::redact_secrets(text),
    ))
}

pub(super) fn preview(state: &AppState, id: &str) -> Vec<Line<'static>> {
    let items = entries(&state.bots, Some(id));
    if items.is_empty() {
        return vec![];
    }
    let mut lines = vec![Line::styled(
        tr(state, "Needs You · ! open", "待处理 · ! 打开"),
        Style::default().add_modifier(Modifier::BOLD),
    )];
    lines.extend(items.into_iter().take(3).map(|(_, item)| {
        let label = action(state, item.kind);
        Line::from(display_text(&item.summary).map_or_else(
            || label.to_owned(),
            |summary| format!("{label} · {summary}"),
        ))
    }));
    lines
}

// If a selected item disappears, never redirect Enter to a different item.
pub(super) fn refreshed(bots: &mut BotsState) {
    let Some(inbox) = bots.inbox.as_ref() else {
        return;
    };
    let items = entries(bots, inbox.scope.as_deref());
    if inbox.key.is_none() || items.is_empty() {
        let key = items.first().map(|(_, item)| item.key.clone());
        let inbox = bots.inbox.as_mut().unwrap();
        inbox.key = key;
        inbox.scroll = 0;
    }
}

pub(super) fn open(state: &mut AppState, all: bool) -> Vec<Effect> {
    let scope = if all {
        None
    } else {
        let Some(id) = state.bots.row_id(state.bots.selected) else {
            return vec![];
        };
        Some(id.to_owned())
    };
    let items = entries(&state.bots, scope.as_deref());
    let direct = !all && items.len() == 1;
    let key = items.first().map(|(_, item)| item.key.clone());
    state.bots.inbox = Some(Inbox {
        scope,
        key,
        scroll: 0,
    });
    if direct { visit(state) } else { vec![] }
}

fn visit(state: &mut AppState) -> Vec<Effect> {
    if !state.runtime_connected || state.bots.stale {
        return vec![];
    }
    let Some(inbox) = state.bots.inbox.as_ref() else {
        return vec![];
    };
    let Some((bot, item)) = entries(&state.bots, inbox.scope.as_deref())
        .into_iter()
        .find(|(_, item)| Some(&item.key) == inbox.key.as_ref())
    else {
        return vec![];
    };
    let id = bot.id.to_string();
    use BotAttentionKind::*;
    match item.kind {
        Approval | Clarification => {
            let Some(session_id) = item.session_id.clone() else {
                return vec![];
            };
            // A bare ID can name the current chat in a different store.
            // Resolve the selected interaction's owner before switching views.
            let mut history = state
                .bots
                .list
                .iter()
                .flat_map(|entry| &entry.sessions)
                .filter(|session| session.session_id == session_id);
            if let Some(first) = history.next()
                && history.any(|session| session.source_id != first.source_id)
            {
                if state.bots.chat_query.is_some() {
                    return vec![];
                }
                let Some(request) = bot
                    .sessions
                    .iter()
                    .find(|session| {
                        session.session_id == session_id
                            && item.source_id.as_deref() == Some(session.source_id.as_str())
                            && !session.source_id.is_empty()
                    })
                    .and_then(|selected| existing_chat_request(id, selected))
                else {
                    state.bots.error = Some(
                        tr(
                            state,
                            "Cannot identify this session's project",
                            "无法确认待处理会话所属项目",
                        )
                        .to_owned(),
                    );
                    return vec![];
                };
                state.bots.inbox = None;
                return vec![chat_effect(state, request)];
            }
            state.active_screen = Screen::Conversation;
            state.screen_scroll = 0;
            vec![Effect::Send(ClientCommand::OpenSessionFor {
                requester_session_id: state.session_id.clone(),
                session_id,
            })]
        }
        Review | Task | TaskBudget => {
            let Some(task) = item.task_id.as_ref().map(BotTaskId::new) else {
                return vec![];
            };
            crate::bot_work::open_tasks(state, id, Some(task))
        }
        Worker => {
            let Some(worker) = item.worker_id.as_ref().map(BotWorkerId::new) else {
                return vec![];
            };
            crate::bot_work::open_workers(state, id, Some(worker))
        }
        Grant | AutomationBudget => {
            let Some(rule) = item.automation_id.clone() else {
                return vec![];
            };
            let grant = item.kind == Grant;
            crate::bot_automation::open_for_attention(state, &id, rule, grant)
        }
    }
}

pub(super) fn key(state: &mut AppState, key: &KeyEvent) -> Vec<Effect> {
    match key.code {
        KeyCode::Esc => state.bots.inbox = None,
        KeyCode::Enter => return visit(state),
        KeyCode::Char('r') if state.runtime_connected && state.bots.list_query.is_none() => {
            return list_effects(state);
        }
        KeyCode::Up | KeyCode::Down | KeyCode::Char('j' | 'k') => {
            let inbox = state.bots.inbox.as_ref().unwrap();
            let items = entries(&state.bots, inbox.scope.as_deref());
            let current = items
                .iter()
                .position(|(_, item)| Some(&item.key) == inbox.key.as_ref());
            let index = match current {
                Some(i) if matches!(key.code, KeyCode::Down | KeyCode::Char('j')) => {
                    (i + 1).min(items.len().saturating_sub(1))
                }
                Some(i) => i.saturating_sub(1),
                None => 0,
            };
            let key = items.get(index).map(|(_, item)| item.key.clone());
            let inbox = state.bots.inbox.as_mut().unwrap();
            inbox.key = key;
            inbox.scroll = 0;
        }
        KeyCode::PageUp | KeyCode::PageDown => {
            let scroll = &mut state.bots.inbox.as_mut().unwrap().scroll;
            *scroll = if key.code == KeyCode::PageUp {
                scroll.saturating_sub(3)
            } else {
                scroll.saturating_add(3)
            };
        }
        _ => {}
    }
    vec![]
}

fn action(state: &AppState, kind: BotAttentionKind) -> &'static str {
    use BotAttentionKind::*;
    match kind {
        Approval => tr(state, "Review approval", "查看审批"),
        Clarification => tr(state, "Answer question", "回答问题"),
        Review => tr(state, "Review delivery", "验收交付"),
        Task => tr(state, "Review task", "查看任务"),
        TaskBudget => tr(state, "Review task budget", "查看任务预算"),
        Worker => tr(state, "Review Worker", "查看 Worker"),
        Grant => tr(state, "Review grant", "重新授权"),
        AutomationBudget => tr(state, "Review automation budget", "查看自动化预算"),
    }
}

// Use the same compact suffix as the Desktop task owner. Allocate each
// member a separate column budget so a long group title cannot hide them.
fn identity<'a>(
    id: &str,
    rows: impl Iterator<Item = (&'a str, &'a str)> + Clone,
    fallback: &str,
    width: usize,
) -> String {
    let Some((_, name)) = rows.clone().find(|(key, _)| *key == id) else {
        return fallback.to_owned();
    };
    let mut peers = rows
        .filter(|(_, n)| *n == name)
        .map(|(key, _)| key)
        .collect::<Vec<_>>();
    let marker = if peers.len() < 2 {
        String::new()
    } else {
        let suffix = id.get(id.len().saturating_sub(6)..).unwrap_or(id);
        if suffix.len() == 6 && peers.iter().filter(|other| other.ends_with(suffix)).count() == 1 {
            format!(" · {suffix}")
        } else {
            peers.sort_unstable();
            format!(" #{}", peers.partition_point(|other| *other < id) + 1)
        }
    };
    let name = display_text(name).unwrap_or_else(|| fallback.to_owned());
    format!(
        "{}{marker}",
        crate::render::truncate_display(&name, width.saturating_sub(marker.width()))
    )
}

fn source(state: &AppState, (bot, item): Entry<'_>, width: usize) -> String {
    let bots = state
        .bots
        .list
        .iter()
        .map(|b| (b.id.as_str(), b.name.as_str()));
    let Some(group_id) = &item.group_id else {
        return identity(bot.id.as_str(), bots, "Bot", width);
    };
    let groups = state
        .bots
        .groups
        .list
        .iter()
        .map(|g| (g.id.as_str(), g.name.as_str()));
    let half = width.saturating_sub(3) / 2;
    let group = identity(group_id, groups, tr(state, "Group", "群组"), half);
    let member = identity(
        item.member_id.as_deref().unwrap_or(bot.id.as_str()),
        bots,
        tr(state, "Member", "群成员"),
        half,
    );
    format!("{group} · {member}")
}

pub(super) fn render(frame: &mut Frame, area: Rect, state: &AppState) {
    let inbox = state.bots.inbox.as_ref().unwrap();
    let items = entries(&state.bots, inbox.scope.as_deref());
    let accent = Style::default()
        .fg(state.theme.accent.primary)
        .add_modifier(Modifier::BOLD);
    let mut lines = vec![];
    if !state.runtime_connected || state.bots.stale {
        lines.push(Line::styled(
            if state.runtime_connected {
                tr(
                    state,
                    "Waiting for a fresh list · r refresh",
                    "等待同步 · r 刷新",
                )
            } else {
                tr(
                    state,
                    "Disconnected · waiting to reconnect",
                    "连接已断开，等待重连",
                )
            },
            Style::default().fg(state.theme.status.warning),
        ));
    } else if partial(&state.bots) {
        lines.push(Line::styled(
            tr(
                state,
                "Some items unavailable · r refresh",
                "部分事项暂不可用 · r 刷新",
            ),
            Style::default().fg(state.theme.status.warning),
        ));
    }
    if items.is_empty() {
        if state.runtime_connected && !partial(&state.bots) {
            lines.push(Line::from(tr(state, "No pending items", "暂无待处理事项")));
        }
    } else if let Some(index) = items
        .iter()
        .position(|(_, item)| Some(&item.key) == inbox.key.as_ref())
    {
        let (bot, item) = items[index];
        let width = area.width as usize;
        let height = (area.height as usize).saturating_sub(lines.len());
        let count = (height / 3).clamp(1, 6).min(items.len());
        let start = (index + 1).saturating_sub(count);
        for (i, &entry) in items.iter().enumerate().skip(start).take(count) {
            let selected = i == index;
            let prefix = format!(
                "{} {}/{}  {} · ",
                if selected { "›" } else { " " },
                i + 1,
                items.len(),
                action(state, entry.1.kind),
            );
            let text = format!(
                "{prefix}{}",
                source(state, entry, width.saturating_sub(prefix.width()))
            );
            lines.push(Line::styled(
                crate::render::truncate_display(&text, width),
                if selected { accent } else { Style::default() },
            ));
        }
        use leveler_client_protocol::bot::BotWorkspaceKind;
        let project = match item.workspace_kind {
            Some(BotWorkspaceKind::Projectless) => tr(state, "No project", "无项目").to_owned(),
            Some(BotWorkspaceKind::Managed) => {
                tr(state, "Session folder", "会话工作目录").to_owned()
            }
            _ => item
                .workspace
                .as_deref()
                .or(bot.config.default_workspace.as_deref())
                .and_then(|path| std::path::Path::new(path).file_name())
                .and_then(|s| s.to_str())
                .and_then(display_text)
                .unwrap_or_default(),
        };
        let at = chrono::DateTime::parse_from_rfc3339(&item.created_at)
            .map(|at| {
                at.with_timezone(&chrono::Local)
                    .format("%Y-%m-%d %H:%M")
                    .to_string()
            })
            .unwrap_or_default();
        let mut detail = vec![format!(
            "{} · {at}",
            crate::render::truncate_display(&project, width.saturating_sub(20))
        )];
        detail.extend(
            item.task_title
                .iter()
                .chain(item.worker_title.iter())
                .filter(|title| **title != item.summary)
                .filter_map(|v| display_text(v)),
        );
        detail.extend(display_text(&item.summary));
        let rows = detail
            .iter()
            .flat_map(|s| crate::render::wrap(s, width.max(1)))
            .collect::<Vec<_>>();
        let scroll = inbox
            .scroll
            .min(rows.len().saturating_sub(height.saturating_sub(count)));
        lines.extend(rows.into_iter().skip(scroll).map(Line::from));
    } else {
        lines.push(Line::from(tr(
            state,
            "List changed · ↑↓ select another item",
            "列表已更新，按 ↑↓ 选择事项",
        )));
    }
    frame.render_widget(Paragraph::new(lines), area);
}
