//! The mixed directory is a view of the two existing list responses.
use super::*;
use crate::composer::Composer;

#[derive(Debug, Default, PartialEq, Eq, Clone, Copy)]
pub(super) enum Filter {
    #[default]
    All,
    Bots,
    Groups,
    Attention,
}

#[derive(Debug, Default)]
pub(super) struct Navigation {
    pub filter: Filter,
    pub search: Composer,
    pub searching: bool,
    new_group: Option<bool>,
}

impl BotsState {
    pub(crate) fn navigating(&self) -> bool {
        self.nav.searching || self.nav.new_group.is_some()
    }

    pub(crate) fn navigation_hint(&self, state: &AppState) -> Option<&'static str> {
        if self.nav.searching {
            Some(tr(
                state,
                "Enter results · Esc clear",
                "Enter 查看结果 · Esc 清空",
            ))
        } else if self.nav.new_group.is_some() {
            Some(tr(
                state,
                "↑↓ choose · Enter create · Esc cancel",
                "↑↓ 选择 · Enter 新建 · Esc 取消",
            ))
        } else {
            None
        }
    }
}

fn refresh(state: &mut AppState) {
    let selected = state.bots.row_id(state.bots.selected).map(str::to_owned);
    state.bots.reorder();
    if let Some(id) = selected.as_deref() {
        select_by_id(state, id);
    }
    clamp_selection(state);
    if selected.as_deref() != state.bots.row_id(state.bots.selected) {
        state.bots.select_default_recipient();
    }
}

pub(super) fn insert(state: &mut AppState, text: &str) {
    state
        .bots
        .nav
        .search
        .insert_str(&text.replace(['\r', '\n'], " "));
    refresh(state);
}

pub(super) fn back(state: &mut AppState) -> bool {
    if state.bots.nav.new_group.take().is_some() {
        return true;
    }
    if state.bots.nav.searching || !state.bots.nav.search.is_empty() {
        state.bots.nav.searching = false;
        state.bots.nav.search.replace("");
    } else if state.bots.nav.filter != Filter::All {
        state.bots.nav.filter = Filter::All;
    } else {
        return false;
    }
    refresh(state);
    true
}

fn can_group(state: &AppState) -> bool {
    state
        .bots
        .list
        .iter()
        .filter(|b| b.accessible_here && b.lifecycle == BotLifecycle::Active)
        .take(2)
        .count()
        == 2
}

pub(super) fn key(state: &mut AppState, key: &KeyEvent) -> Option<Vec<Effect>> {
    let nav = &mut state.bots.nav;
    if nav.searching {
        match key.code {
            KeyCode::Esc => {
                back(state);
            }
            KeyCode::Enter => nav.searching = false,
            _ => {
                nav.search.apply_editing_key(*key);
                refresh(state);
            }
        }
        return Some(vec![]);
    }
    if let Some(group) = nav.new_group {
        match key.code {
            KeyCode::Esc => nav.new_group = None,
            KeyCode::Up
            | KeyCode::Down
            | KeyCode::Tab
            | KeyCode::BackTab
            | KeyCode::Char('j' | 'k') => nav.new_group = Some(!group),
            KeyCode::Enter | KeyCode::Char('c' | 'g') => {
                let create_group =
                    key.code == KeyCode::Char('g') || (key.code == KeyCode::Enter && group);
                if create_group && !can_group(state) {
                    state.bots.nav.new_group = Some(true);
                } else {
                    state.bots.nav.new_group = None;
                    return if create_group {
                        group::handle_key(
                            state,
                            &KeyEvent::new(KeyCode::Char('g'), KeyModifiers::NONE),
                        )
                    } else {
                        Some(form::open(state, None))
                    };
                }
            }
            _ => {}
        }
        return Some(vec![]);
    }
    if state.bots.action_query.is_some() || state.bots.chat_query.is_some() {
        return None;
    }
    match key.code {
        KeyCode::Char('N' | '+') => state.bots.nav.new_group = Some(false),
        KeyCode::Char('g') if !can_group(state) => state.bots.nav.new_group = Some(true),
        KeyCode::Char('/') => state.bots.nav.searching = true,
        KeyCode::Char('f') => {
            state.bots.nav.filter = match state.bots.nav.filter {
                Filter::All => Filter::Bots,
                Filter::Bots => Filter::Groups,
                Filter::Groups => Filter::Attention,
                Filter::Attention => Filter::All,
            };
            refresh(state);
        }
        _ => return None,
    }
    Some(vec![])
}

pub(super) fn render(frame: &mut Frame, area: Rect, state: &AppState) -> Option<Rect> {
    let nav = &state.bots.nav;
    let accent = Style::default()
        .fg(state.theme.accent.primary)
        .add_modifier(Modifier::BOLD);
    if let Some(group) = nav.new_group {
        let mut lines = vec![
            Line::styled(tr(state, "New", "新建"), accent),
            Line::from(""),
        ];
        for (selected, text) in [
            (!group, tr(state, "c  New Bot", "c  新建 Bot")),
            (group, tr(state, "g  Create group", "g  创建群组")),
        ] {
            lines.push(Line::styled(
                format!("{} {text}", if selected { "›" } else { " " }),
                if selected { accent } else { Style::default() },
            ));
        }
        if !can_group(state) {
            lines.push(Line::from(tr(
                state,
                "A group needs two active Bots in this project. Press c to create a Bot.",
                "建群需要当前项目内两位已启用的 Bot。按 c 新建 Bot。",
            )));
        }
        frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), area);
        return None;
    }
    if state.bots.choosing() {
        return Some(area);
    }
    let filter = match nav.filter {
        Filter::All => tr(state, "All", "全部"),
        Filter::Bots => "Bot",
        Filter::Groups => tr(state, "Groups", "群组"),
        Filter::Attention => tr(state, "Needs You", "待处理"),
    };
    let query = if nav.searching {
        form::input_line(&nav.search, area.width.saturating_sub(16) as usize)
    } else if !nav.search.is_empty() {
        nav.search.text().to_owned()
    } else {
        tr(state, "Search", "搜索").to_owned()
    };
    let line = if nav.searching || !nav.search.is_empty() {
        format!("f {filter}  / {query}")
    } else {
        format!(
            "f {filter}  / {query}  {}",
            tr(
                state,
                "N New  I Needs You  ! Selected",
                "N 新建  I 待我处理  ! 当前事项"
            )
        )
    };
    frame.render_widget(
        Paragraph::new(line).style(Style::default().fg(state.theme.text.secondary)),
        area,
    );
    Some(Rect::new(
        area.x,
        area.y + 1,
        area.width,
        area.height.saturating_sub(1),
    ))
}
