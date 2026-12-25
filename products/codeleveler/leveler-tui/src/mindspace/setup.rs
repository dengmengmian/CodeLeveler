use super::*;
use crate::composer::Composer;
use crate::render::text::{row_window, wrap_with_caret};

#[derive(Debug, Default)]
pub(super) struct Setup {
    create: bool,
    fields: [Composer; 3],
    focus: usize,
    pub(super) confirming: bool,
}

pub(super) fn start(state: &mut AppState, create: bool) {
    if state.mindspace.action_query.is_some() {
        state.mindspace.error = Some(state.t().mindspace.action_busy.into());
        return;
    }
    let Some(status) = state.mindspace.status.as_ref() else {
        return;
    };
    let mut setup = Setup {
        create,
        focus: usize::from(!create),
        ..Default::default()
    };
    let vault = if create {
        status
            .suggested_vault_path
            .as_deref()
            .or(status.vault_path.as_deref())
    } else {
        status.vault_path.as_deref()
    };
    let state_path = if create {
        status
            .suggested_state_path
            .as_deref()
            .or(status.state_path.as_deref())
    } else {
        status.state_path.as_deref()
    };
    setup.fields[1].replace(vault.unwrap_or_default());
    setup.fields[2].replace(state_path.unwrap_or_default());
    state.mindspace.error = None;
    state.mindspace.notice = None;
    state.mindspace.setup = Some(Box::new(setup));
}

pub(crate) fn insert_text(state: &mut AppState, text: &str) -> bool {
    let Some(setup) = &mut state.mindspace.setup else {
        return false;
    };
    if !setup.confirming && state.mindspace.action_query.is_none() {
        if text.chars().any(char::is_control) {
            state.mindspace.error = Some(state.t().mindspace.setup_invalid.into());
        } else {
            setup.fields[setup.focus].insert_str(text);
            state.mindspace.error = None;
        }
    }
    true
}

pub(super) fn key(state: &mut AppState, key: &KeyEvent) -> Vec<Effect> {
    let Some(setup) = &mut state.mindspace.setup else {
        return vec![];
    };
    if state.mindspace.action_query.is_some() {
        if state.mindspace.action_timed_out {
            match key.code {
                KeyCode::Esc => crate::memory::close(state),
                KeyCode::Char('r') => {
                    // The write may have completed. Read the current space;
                    // never retry a configuration change implicitly.
                    state.mindspace.reset();
                    activate(state);
                    return vec![send_status_query(state, Instant::now())];
                }
                _ => {}
            }
        }
        return vec![];
    }
    if key.code == KeyCode::Esc {
        if setup.confirming {
            setup.confirming = false;
        } else {
            state.mindspace.setup = None;
        }
        state.mindspace.error = None;
        return vec![];
    }
    if setup.confirming {
        if key.code != KeyCode::Char('y') || !key.modifiers.is_empty() {
            return vec![];
        }
        if !state.runtime_connected {
            state.mindspace.error = Some(state.t().connection_lost.into());
            return vec![];
        }
        let query_id = CommandId::generate();
        let command = ClientCommand::ConfigureMindSpace {
            session_id: state.session_id.clone(),
            query_id: Some(query_id.clone()),
            create: setup.create,
            name: setup.fields[0].text().trim().to_owned(),
            vault_path: setup.fields[1].text().to_owned(),
            state_path: setup.fields[2].text().to_owned(),
        };
        if begin_action(state, query_id, "configure_space") {
            return vec![Effect::Send(command)];
        }
        return vec![];
    }
    state.mindspace.error = None;
    let first = usize::from(!setup.create);
    match key.code {
        KeyCode::Up => setup.focus = setup.focus.saturating_sub(1).max(first),
        KeyCode::Tab | KeyCode::Down => {
            setup.focus = if setup.focus == 2 {
                first
            } else {
                setup.focus + 1
            };
        }
        KeyCode::Enter if setup.focus < 2 => setup.focus += 1,
        KeyCode::Enter => {
            if let Some(index) = (first..=2).find(|&i| {
                let text = setup.fields[i].text();
                text.trim().is_empty() || (i > 0 && !std::path::Path::new(text).is_absolute())
            }) {
                setup.focus = index;
                state.mindspace.error = Some(state.t().mindspace.setup_invalid.into());
            } else {
                setup.confirming = true;
            }
        }
        _ => {
            setup.fields[setup.focus].apply_editing_key(*key);
        }
    }
    vec![]
}

pub(super) fn render(frame: &mut Frame, area: Rect, state: &AppState, setup: &Setup) {
    let t = state.t().mindspace;
    let theme = &state.theme;
    let width = area.width as usize;
    let mut lines = Vec::new();
    let mut caret = None;
    let heading = if setup.create {
        t.setup_create
    } else {
        t.setup_open
    };
    push_wrapped(
        &mut lines,
        heading,
        Style::default().fg(theme.accent.primary),
        width,
    );
    for (i, label) in t
        .setup_fields
        .iter()
        .enumerate()
        .skip(usize::from(!setup.create))
    {
        let field = &setup.fields[i];
        let focused = i == setup.focus && !setup.confirming;
        let style = if focused {
            Style::default().fg(theme.accent.primary)
        } else {
            Style::default().fg(theme.text.secondary)
        };
        lines.push(Line::styled(*label, style));
        let (rows, caret_row) =
            wrap_with_caret(field.text(), field.cursor_row_col_display(), width, 0, 0);
        if focused {
            caret = Some((
                lines.len() + caret_row,
                rows[caret_row].caret_col.unwrap_or_default(),
            ));
        }
        for row in rows {
            lines.push(Line::styled(
                row.text,
                Style::default()
                    .fg(theme.text.primary)
                    .bg(theme.surface.input),
            ));
        }
    }
    let (hint, color) = if let Some(error) = &state.mindspace.error {
        (error.as_str(), theme.status.error)
    } else if let Some(notice) = &state.mindspace.notice {
        (notice.as_str(), theme.text.muted)
    } else if setup.confirming {
        (t.setup_confirm, theme.status.warning)
    } else {
        (t.setup_keys, theme.text.muted)
    };
    let mut footer = Vec::new();
    push_wrapped(&mut footer, hint, Style::default().fg(color), width);
    let [body, bottom] = Layout::vertical([
        Constraint::Min(1),
        Constraint::Length(footer.len().min(3) as u16),
    ])
    .areas(area);
    let (scroll, _) = row_window(
        lines.len(),
        caret.map_or(0, |(row, _)| row),
        body.height as usize,
    );
    frame.render_widget(Paragraph::new(lines).scroll((scroll as u16, 0)), body);
    frame.render_widget(Paragraph::new(footer), bottom);
    if let Some((row, col)) = caret {
        frame.set_cursor_position((
            body.x + col.min(width - 1) as u16,
            body.y + (row - scroll) as u16,
        ));
    }
}
