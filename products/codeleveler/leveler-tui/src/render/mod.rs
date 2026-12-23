//! Draws [`AppState`] to a Ratatui frame: header, transcript, status line, and
//! the composer. Layout degrades on narrow terminals .

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use unicode_width::UnicodeWidthStr;

use crate::screen::Screen;
use crate::state::AppState;
use crate::theme::Theme;
use crate::tool_cell::render_tools_screen;

/// Whether the child behind this activity was stopped at a bound rather than
/// failing. Reads the typed stop, never the summary prose: `Incomplete`,
/// `Budget`, `Cancelled` and `Lost` are all "did not finish", and only a
/// runtime-typed `Failed` (or an untyped terminal) is a failure.
fn child_stopped_at_a_bound(state: &AppState, id: &crate::activity::ActivityId) -> bool {
    use leveler_client_protocol::ChildStop;
    let crate::activity::ActivityId::Child(child_id) = id else {
        return false;
    };
    state
        .team
        .children
        .iter()
        .find(|c| &c.id == child_id)
        .is_some_and(|c| {
            matches!(
                c.stop,
                Some(
                    ChildStop::Incomplete
                        | ChildStop::Budget
                        | ChildStop::Cancelled
                        | ChildStop::Lost
                )
            )
        })
}

/// Activity Detail: a Secondary Surface over the conversation.
///
/// Observational: Esc backs out without cancelling anything, and `x` stops a
/// running task only through the runtime's own cancellation path. The page owns
/// no lifecycle — it renders the same [`crate::activity::summaries`] projection
/// the status strip does, inside the same shell every other Secondary Surface
/// uses.
fn render_activity_screen(frame: &mut Frame, area: ratatui::layout::Rect, state: &mut AppState) {
    use crate::activity::ActivityKind;
    let t = state.t();
    let Some(id) = state.activity_open.clone() else {
        render_activity_stale(frame, area, state);
        return;
    };
    let Some(summary) = crate::activity::summaries(state)
        .into_iter()
        .find(|s| s.id == id)
    else {
        render_activity_stale(frame, area, state);
        return;
    };
    let detail_title = match summary.kind {
        ActivityKind::BackgroundTask => t.activity_title_background,
        ActivityKind::ChildAgent => t.activity_title_child,
    };
    let mut layout = crate::secondary::page_layout(state, area, 0);
    let stop = match &id {
        crate::activity::ActivityId::Background(task_id)
            if state
                .background_task_labels
                .get(task_id)
                .is_some_and(|task| task.is_running()) =>
        {
            background_stop_rect(layout.footer, t).map(|rect| (rect, task_id.clone()))
        }
        _ => None,
    };
    if let Some((rect, _)) = &stop {
        // Reserve the button before drawing hints, including on narrow terminals.
        layout.footer.width = layout.footer.width.saturating_sub(rect.width + 2);
    }
    let body = layout.content;
    if body.width == 0 || body.height == 0 {
        return;
    }
    // Measure the body first: the follow chip in the footer reads the viewport
    // state this frame publishes, so the hint and the body agree on which frame
    // the user is looking at.
    let lines = activity_screen_lines(state, &id, &summary, body.width as usize, &state.theme, t);
    let height = body.height as usize;
    crate::activity::sync_view(state, lines.len(), height);
    let hint = activity_footer_hint(state, &id, &summary, t);
    let page = crate::secondary::SecondaryPage {
        title: detail_title,
        status: crate::secondary::main_status_spans(state, area.width as usize),
        hint: &hint,
    };
    crate::secondary::draw_header(frame, state, &layout, &page);
    crate::secondary::draw_footer(frame, state, &layout, &page);
    let offset = state
        .activity_view
        .scroll
        .min(state.activity_view.max_scroll);
    let total = lines.len();
    let visible: Vec<Line<'static>> = lines.into_iter().skip(offset).take(height).collect();
    frame.render_widget(Paragraph::new(visible), body);
    crate::render::paint_scrollbar(frame, body, total, offset, &state.theme);
    if let Some((rect, task_id)) = stop {
        render_background_stop(frame, rect, &task_id, state);
    }
}

/// A closed / retired activity: still inside the shared shell, so the chrome
/// never flickers between two layouts.
fn render_activity_stale(frame: &mut Frame, area: ratatui::layout::Rect, state: &mut AppState) {
    let t = state.t();
    let page = crate::secondary::SecondaryPage {
        title: t.activity_title_background,
        status: crate::secondary::main_status_spans(state, area.width as usize),
        hint: t.activity_esc,
    };
    let layout = crate::secondary::page_layout(state, area, 0);
    crate::secondary::draw_header(frame, state, &layout, &page);
    crate::secondary::draw_footer(frame, state, &layout, &page);
    let lines = vec![Line::from(Span::styled(
        t.activity_stale.to_string(),
        Style::default().fg(state.theme.text.muted),
    ))];
    frame.render_widget(Paragraph::new(lines), layout.content);
}

/// The Background Tasks page: a master/detail console.
///
/// The top pane is the job list (running first, then recently finished); ↑/↓
/// selects. The bottom pane is the selected task's status, its runtime facts
/// (pid, elapsed, exit code) and its real retained stdout/stderr, updated live
/// from the same events the list is built from. The page owns no lifecycle:
/// `x` stops the selected task through the runtime's cancellation command, and
/// Esc never touches a process.
/// The Team page: every child agent of the session, with the selected child's
/// inspector beside it.
///
/// The bottom roster is a glance at what is running and cannot grow past a few
/// rows; this page is where the full list lives, so six children stay reachable
/// exactly like two. It is observational, like the roster: Enter opens a child's
/// detail, `x` stops a running one, and nothing here cancels work by itself.
/// The full-output page: a Secondary Surface over the conversation whose body
/// is a window over a file-backed row index.
///
/// The page never builds the whole output. It asks [`crate::output_view::OutputView`]
/// for exactly the rows the body can paint; selection is highlighted from the
/// same rows. While the index is being built it paints the bounded provisional
/// tail instead of an empty screen.
fn render_output_screen(frame: &mut Frame, area: Rect, state: &mut AppState) {
    let t = state.t();
    let page_title = state
        .output_view
        .as_ref()
        .map(|view| {
            if view.title.trim().is_empty() {
                t.output_screen_title.to_string()
            } else {
                format!("{} · {}", t.output_screen_title, view.title)
            }
        })
        .unwrap_or_else(|| t.output_screen_title.to_string());
    let page_data = state.output_view.as_ref().map(|view| {
        let rows_label = view
            .total_rows()
            .map(|rows| t.output_screen_rows.replace("{}", &rows.to_string()))
            .unwrap_or_else(|| t.output_screen_loading.to_string());
        let follow = if view.follow {
            t.output_screen_follow
        } else {
            t.output_screen_paused
        };
        let mut facts = Vec::new();
        if let Some(completeness) = view.completeness.label(t) {
            facts.push(completeness.to_string());
        }
        facts.push(rows_label);
        facts.push(follow.to_string());
        if let Some(exit) = view.meta.exit_code {
            facts.push(t.user_shell_exit_code.replacen("{}", &exit.to_string(), 1));
        }
        if let Some(duration_ms) = view.meta.duration_ms {
            facts.push(crate::status_line::fmt_elapsed(duration_ms / 1000));
        }
        if view.meta.has_stderr {
            facts.push(t.output_screen_stderr_present.to_string());
        }
        facts.join(" · ")
    });
    let body_facts = page_data.clone();
    let body_command = state
        .output_view
        .as_ref()
        .map(|view| view.title.clone())
        .filter(|title| !title.trim().is_empty());
    // Copy feedback is otherwise painted only on the Conversation strip; a
    // secondary page must still say whether the clipboard write happened.
    let (status_text, status_color) = match state.notification.as_ref() {
        Some(note) => {
            use leveler_client_protocol::NotificationLevel;
            let (icon, color) = match note.level {
                NotificationLevel::Info => ("ℹ", state.theme.accent.primary),
                NotificationLevel::Warning => ("⚠", state.theme.status.warning),
                NotificationLevel::Error => ("✕", state.theme.status.error),
            };
            (Some(format!("{icon} {}", note.message)), color)
        }
        None => (page_data, state.theme.text.muted),
    };
    let page = crate::secondary::SecondaryPage {
        title: &page_title,
        status: status_text
            .map(|status| vec![Span::styled(status, Style::default().fg(status_color))])
            .unwrap_or_default(),
        hint: t.output_screen_hint,
    };
    let layout = crate::secondary::page_layout(state, area, 0);
    crate::secondary::draw_header(frame, state, &layout, &page);
    crate::secondary::draw_footer(frame, state, &layout, &page);
    let body = layout.content;
    if body.width == 0 || body.height == 0 {
        return;
    }
    // The hosted card's title row names the group, not the command. Keep the
    // source identity and execution facts inside the body, above the window,
    // without turning the output itself into a second metadata document.
    let mut content_area = body;
    if state.output_view.is_some() && body.height >= 4 {
        let meta_rows = 3u16;
        let command = body_command.clone().unwrap_or_default();
        let command_line = format!(
            "{}  {}",
            t.output_screen_command,
            crate::render::truncate_display(&command, body.width.saturating_sub(8) as usize)
        );
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                crate::render::truncate_display(&command_line, body.width as usize),
                Style::default()
                    .fg(state.theme.text.primary)
                    .add_modifier(Modifier::BOLD),
            ))),
            Rect { height: 1, ..body },
        );
        let facts = body_facts.clone().unwrap_or_default();
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                crate::render::truncate_display(&facts, body.width as usize),
                Style::default().fg(state.theme.text.muted),
            ))),
            Rect {
                y: body.y + 1,
                height: 1,
                ..body
            },
        );
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                "─".repeat(body.width as usize),
                Style::default().fg(state.theme.border.subtle),
            ))),
            Rect {
                y: body.y + 2,
                height: 1,
                ..body
            },
        );
        content_area = Rect {
            y: body.y + meta_rows,
            height: body.height.saturating_sub(meta_rows),
            ..body
        };
    }
    let Some(view) = state.output_view.as_mut() else {
        let line = Line::from(Span::styled(
            t.output_screen_no_view.to_string(),
            Style::default().fg(state.theme.text.muted),
        ));
        frame.render_widget(Paragraph::new(line), content_area);
        return;
    };
    let width = content_area.width as usize;
    view.rect = Some((
        content_area.x,
        content_area.y,
        content_area.width,
        content_area.height,
    ));
    state.output_rect = view.rect;
    let height = content_area.height as usize;
    view.sync_geometry(height);
    if view
        .index
        .as_ref()
        .is_some_and(|index| index.width != width)
    {
        // The reducer rebuilds at the new width; painting the old rows would
        // put wrapped text under the wrong columns.
        let line = Line::from(Span::styled(
            t.output_screen_reflow.to_string(),
            Style::default().fg(state.theme.text.muted),
        ));
        frame.render_widget(Paragraph::new(line), content_area);
        return;
    }
    if let Some(error) = view.error.clone().filter(|_| view.index.is_none()) {
        let line = Line::from(Span::styled(
            error,
            Style::default().fg(state.theme.status.error),
        ));
        frame.render_widget(Paragraph::new(line), body);
        return;
    }
    let rows = match view.visible(height) {
        Ok(rows) => rows,
        Err(error) => {
            let line = Line::from(Span::styled(
                error,
                Style::default().fg(state.theme.status.error),
            ));
            frame.render_widget(Paragraph::new(line), content_area);
            return;
        }
    };
    if rows.is_empty() {
        let line = Line::from(Span::styled(
            t.output_screen_empty.to_string(),
            Style::default().fg(state.theme.text.muted),
        ));
        frame.render_widget(Paragraph::new(line), content_area);
        return;
    }
    let selection = view.selection.clone();
    let scroll = view.scroll;
    let lines: Vec<Line<'static>> = rows
        .into_iter()
        .enumerate()
        .map(|(offset, row)| {
            let line = Line::from(Span::styled(
                row.display,
                Style::default().fg(state.theme.text.secondary),
            ));
            crate::selection::apply_selection_highlight(
                line,
                scroll + offset,
                &selection,
                &state.theme,
            )
        })
        .collect();
    frame.render_widget(Paragraph::new(lines), content_area);
}

fn render_team_screen(frame: &mut Frame, area: Rect, state: &mut AppState) {
    let t = state.t();
    let hint = if state.team.children.is_empty() {
        t.team_page_hint_empty
    } else {
        t.team_page_hint
    };
    let counts = state.team.children.len().to_string();
    let page = crate::secondary::SecondaryPage {
        title: t.team_page_title,
        status: vec![Span::styled(
            counts,
            Style::default().fg(state.theme.text.muted),
        )],
        hint,
    };
    let layout = crate::secondary::page_layout(state, area, 0);
    crate::secondary::draw_header(frame, state, &layout, &page);
    crate::secondary::draw_footer(frame, state, &layout, &page);
    let theme = &state.theme;
    let body = layout.content;
    if body.width == 0 || body.height == 0 {
        return;
    }

    const TEAM_SPLIT: crate::layout::SplitSpec = crate::layout::SplitSpec {
        axis: crate::layout::SplitAxis::Horizontal,
        primary_pct: 38,
        primary_min: 18,
        detail_min: 28,
        min_dual_width: 72,
        min_dual_height: 8,
    };
    let single_focus = if state.page_focus == crate::layout::SplitFocus::Detail {
        crate::layout::SplitFocus::Detail
    } else {
        crate::layout::SplitFocus::Primary
    };
    let split = crate::layout::split_pane(body, TEAM_SPLIT)
        .unwrap_or_else(|| crate::layout::single_pane(body, single_focus));
    state.page_split = Some(crate::state::PageSplit {
        screen: Screen::Team,
        layout: split,
    });
    let list_area = split.primary;
    let detail_area = split.detail;

    state.screen_rows.clear();
    let mut lines: Vec<Line<'static>> = Vec::new();
    let mut hits: Vec<crate::render::RowHitSpec> = Vec::new();
    if state.team.children.is_empty() {
        lines.extend(crate::render::list_state_lines(
            crate::render::ListStateBlock {
                kind: crate::render::ListStateKind::Empty,
                message: t.team_page_empty,
                detail: None,
            },
            theme,
            list_area.width as usize,
        ));
    }
    let selected = state.team_selected.clone();
    let rows = crate::multi_agent::roster_rows(&state.team, state.elapsed_secs, t);
    for (index, row) in rows.iter().enumerate() {
        let Some(child) = state.team.children.get(index) else {
            continue;
        };
        let on = selected.as_deref() == Some(child.id.as_str());
        let (glyph, tone) = match row.tone {
            crate::multi_agent::RosterTone::Active => ("●", crate::render::RowTone::Info),
            crate::multi_agent::RosterTone::Done => ("✓", crate::render::RowTone::Success),
            crate::multi_agent::RosterTone::Failed => ("✗", crate::render::RowTone::Error),
            crate::multi_agent::RosterTone::Unconfirmed => ("!", crate::render::RowTone::Warning),
        };
        let mut list_row = crate::render::ListRow::new(row.label.clone())
            .status(glyph, tone)
            .description(row.activity.clone());
        if let Some(meta) = row.meta.as_deref().filter(|meta| !meta.is_empty()) {
            list_row = list_row.meta(meta);
        }
        let focused = !split.dual || state.page_focus == crate::layout::SplitFocus::Primary;
        let paint = crate::render::row_paint(state, &child.id, on, focused);
        let row_lines =
            crate::render::list_row_lines(&list_row, paint, theme, list_area.width as usize);
        hits.push(crate::render::RowHitSpec {
            line: lines.len(),
            height: row_lines.len() as u16,
            key: child.id.clone(),
        });
        lines.extend(row_lines);
    }
    let selected_line = selected
        .as_deref()
        .and_then(|id| hits.iter().find(|hit| hit.key == id).map(|hit| hit.line));
    if list_area.width > 0 && list_area.height > 0 {
        crate::render::render_list_rows_with_spans(
            frame,
            list_area,
            lines,
            &hits,
            selected_line.unwrap_or(0),
            theme,
            &mut state.screen_rows,
        );
    }

    // The inspector for the selected child. `inspector_rows` is the one reader
    // of a child's loaded contribution, and this page is where it belongs.
    let detail = state
        .team_selected
        .as_deref()
        .and_then(|id| state.team.children.iter().find(|child| child.id == id))
        .and_then(|view| crate::multi_agent::inspector_rows(view, t));
    let mut body_lines: Vec<Line<'static>> = Vec::new();
    match detail {
        Some(rows) => {
            for row in rows {
                body_lines.push(Line::from(Span::styled(
                    row.text,
                    Style::default().fg(theme.text.primary),
                )));
            }
        }
        None => body_lines.push(Line::from(Span::styled(
            t.team_detail_pending.to_string(),
            Style::default().fg(theme.text.muted),
        ))),
    }
    if detail_area.width > 0 && detail_area.height > 0 {
        let detail: Vec<Line<'static>> = body_lines
            .into_iter()
            .flat_map(|line| {
                let text: String = line.spans.iter().map(|s| s.content.as_ref()).collect();
                crate::render::wrap(&text, detail_area.width as usize)
                    .into_iter()
                    .map(|row| {
                        Line::from(Span::styled(row, Style::default().fg(theme.text.primary)))
                    })
            })
            .collect();
        let max = detail.len().saturating_sub(detail_area.height as usize);
        state.page_scroll = state.page_scroll.min(max);
        crate::render::render_pane_at_offset(frame, detail_area, detail, state.page_scroll, theme);
    }
    crate::render::paint_split_divider(frame, &split, theme);
}

fn render_background_list_screen(frame: &mut Frame, area: Rect, state: &mut AppState) {
    let t = state.t();
    let list = crate::activity::background_job_list(state);
    let counts = format!(
        "{} {} · {} {}",
        t.background_list_running,
        list.running.len(),
        t.background_list_finished,
        list.finished.len()
    );
    let hint = background_page_hint(state, &list, t);
    let page = crate::secondary::SecondaryPage {
        title: t.background_list_title,
        status: vec![Span::styled(
            counts,
            Style::default().fg(state.theme.text.muted),
        )],
        hint: &hint,
    };
    let layout = crate::secondary::page_layout(state, area, 0);
    crate::secondary::draw_header(frame, state, &layout, &page);
    crate::secondary::draw_footer(frame, state, &layout, &page);
    let theme = &state.theme;
    let body = layout.content;
    if body.width == 0 || body.height == 0 {
        return;
    }

    const BACKGROUND_SPLIT: crate::layout::SplitSpec = crate::layout::SplitSpec {
        axis: crate::layout::SplitAxis::Vertical,
        primary_pct: 33,
        primary_min: 1,
        detail_min: 2,
        min_dual_width: 1,
        min_dual_height: 4,
    };
    let single_focus = match state.background_list_focus {
        crate::activity::BackgroundPane::List => crate::layout::SplitFocus::Primary,
        crate::activity::BackgroundPane::Output => crate::layout::SplitFocus::Detail,
    };
    let split = crate::layout::split_pane(body, BACKGROUND_SPLIT)
        .unwrap_or_else(|| crate::layout::single_pane(body, single_focus));
    state.page_split = Some(crate::state::PageSplit {
        screen: Screen::ActivityList,
        layout: split,
    });
    let list_area = split.primary;
    let detail_area = split.detail;
    let BackgroundListBody {
        lines,
        selected_line,
        task_rows,
    } = background_list_body(state, &list, list_area.width.max(1) as usize, theme, t);

    // Keep the selection visible without a second scroll owner: the offset is
    // derived from the selection, so the list needs no scroll state and a
    // resize can never strand the highlighted row.
    let max_offset = lines.len().saturating_sub(list_area.height as usize);
    let offset = selected_line
        .map(|line| line.saturating_sub(list_area.height.saturating_sub(1) as usize))
        .unwrap_or(0)
        .min(max_offset);
    if list_area.width > 0 && list_area.height > 0 {
        state.background_list_rect = Some(list_area);
        for (line, id) in task_rows {
            if line >= offset && line < offset + list_area.height as usize {
                state.background_list_hits.push((
                    Rect {
                        y: list_area.y + (line - offset) as u16,
                        height: 1,
                        ..list_area
                    },
                    id,
                ));
            }
        }
        let list_total = lines.len();
        let visible: Vec<Line<'static>> = lines
            .into_iter()
            .skip(offset)
            .take(list_area.height as usize)
            .collect();
        frame.render_widget(Paragraph::new(visible), list_area);
        paint_scrollbar(frame, list_area, list_total, offset, theme);
    } else {
        state.background_list_rect = None;
    }

    crate::render::paint_split_divider(frame, &split, theme);
    if detail_area.height == 0 {
        return;
    }
    let Some(task_id) = crate::activity::selected_list_task(state) else {
        return;
    };
    let Some(summary) = list.rows().find(|s| s.id.as_key() == task_id).cloned() else {
        return;
    };
    let running = summary.status == crate::activity::ActivityStatus::Running;
    let stop_rect = if running {
        background_stop_rect(
            Rect {
                height: 1,
                ..detail_area
            },
            t,
        )
    } else {
        None
    };
    // Identity and facts stay fixed while only the command/log content scrolls.
    let header_width = detail_area
        .width
        .saturating_sub(stop_rect.map_or(0, |r| r.width + 2));
    let mut header = background_detail_pane_lines(
        state,
        &summary,
        &task_id,
        detail_area.width as usize,
        theme,
        t,
    );
    let detail = header.split_off(2);
    let header =
        background_detail_header_lines(state, &summary, &task_id, header_width as usize, theme, t);
    let header_height = detail_area.height.min(2);
    frame.render_widget(
        Paragraph::new(header),
        Rect {
            width: header_width,
            height: header_height,
            ..detail_area
        },
    );
    let output_area = Rect {
        y: detail_area.y + header_height,
        height: detail_area.height.saturating_sub(header_height),
        ..detail_area
    };
    state.background_output_rect = Some(output_area);
    let bar_theme = theme.clone();
    crate::activity::sync_background_task_view(
        state,
        &task_id,
        detail.len(),
        output_area.height as usize,
    );
    let view = crate::activity::background_task_view(state, &task_id);
    let total = detail.len();
    let offset = view.scroll.min(view.max_scroll);
    let visible: Vec<Line<'static>> = detail
        .into_iter()
        .skip(offset)
        .take(output_area.height as usize)
        .collect();
    frame.render_widget(Paragraph::new(visible), output_area);
    crate::render::paint_scrollbar(frame, output_area, total, offset, &bar_theme);
    if let Some(rect) = stop_rect {
        render_background_stop(frame, rect, &task_id, state);
    }
}

/// The page's footer hint, which follows the pane that owns ↑/↓ and names the
/// follow chip while the output has the keys.
pub(crate) fn background_page_hint(
    state: &AppState,
    list: &crate::activity::BackgroundJobList,
    t: &crate::i18n::UiText,
) -> String {
    use crate::activity::BackgroundPane;
    if list.is_empty() {
        return t.activity_esc.to_string();
    }
    let selected_running = crate::activity::selected_list_task(state)
        .and_then(|id| state.background_task_labels.get(&id))
        .is_some_and(|c| c.is_running());
    match state.background_list_focus {
        BackgroundPane::List => {
            if selected_running {
                t.background_hint_list_running.to_string()
            } else {
                t.background_hint_list_idle.to_string()
            }
        }
        BackgroundPane::Output => {
            let mut hint = String::new();
            if let Some(id) = crate::activity::selected_list_task(state) {
                let view = crate::activity::background_task_view(state, &id);
                let chip = if view.follow {
                    t.activity_follow_on.to_string()
                } else if view.unread > 0 {
                    format!(
                        "{} · {}",
                        t.activity_follow_paused,
                        t.activity_new_lines.replace("{}", &view.unread.to_string())
                    )
                } else {
                    t.activity_follow_paused.to_string()
                };
                hint.push_str(&chip);
                hint.push_str(" · ");
            }
            hint.push_str(t.background_hint_output);
            hint
        }
    }
}

struct BackgroundListBody {
    task_rows: Vec<(usize, String)>,
    lines: Vec<Line<'static>>,
    selected_line: Option<usize>,
}

fn background_stop_rect(row: Rect, t: &crate::i18n::UiText) -> Option<Rect> {
    let width = unicode_width::UnicodeWidthStr::width(t.background_stop_button) as u16;
    (row.height > 0 && row.width >= width).then(|| Rect {
        x: row.right() - width,
        y: row.y,
        width,
        height: 1,
    })
}

/// The stop control lives on the card footer once the page no longer owns
/// a footer row of its own.
fn paint_activity_stop_on_footer(
    frame: &mut Frame,
    state: &mut AppState,
    geom: &crate::workspace::FrameGeom,
) {
    if geom.footer.height == 0 || state.active_screen != Screen::Activity {
        return;
    }
    let Some(crate::activity::ActivityId::Background(id)) = state.activity_open.clone() else {
        return;
    };
    let running = state
        .background_task_labels
        .get(&id)
        .is_some_and(|task| task.is_running());
    if !running {
        return;
    }
    let width = unicode_width::UnicodeWidthStr::width(state.t().background_stop_button) as u16;
    let pad = crate::secondary::card_gutter(geom.footer.width);
    let row = crate::layout::horizontal_inset(geom.footer, pad);
    if row.height == 0 || row.width < width {
        return;
    }
    let rect = Rect {
        x: row.right() - width,
        y: row.y,
        width,
        height: 1,
    };
    render_background_stop(frame, rect, &id, state);
}

fn render_background_stop(frame: &mut Frame, rect: Rect, task_id: &str, state: &mut AppState) {
    frame.render_widget(
        Paragraph::new(Span::styled(
            state.t().background_stop_button,
            Style::default()
                .fg(state.theme.status.warning)
                .add_modifier(Modifier::BOLD),
        )),
        rect,
    );
    state
        .background_stop_hits
        .push((state.active_screen, rect, task_id.to_string()));
}

/// The list body plus the line index of the selected row, or `None` when
/// nothing is selected (or the list is empty).
fn background_list_body(
    state: &AppState,
    list: &crate::activity::BackgroundJobList,
    width: usize,
    theme: &Theme,
    t: &crate::i18n::UiText,
) -> BackgroundListBody {
    let mut lines: Vec<Line<'static>> = Vec::new();
    let mut selected_line = None;
    let mut task_rows = Vec::new();
    let selected = state.background_list_selected.as_deref();
    let focused = state.background_list_focus == crate::activity::BackgroundPane::List;
    if list.is_empty() {
        lines.extend(crate::render::list_state_lines(
            crate::render::ListStateBlock {
                kind: crate::render::ListStateKind::Empty,
                message: t.background_list_empty,
                detail: None,
            },
            theme,
            width,
        ));
        return BackgroundListBody {
            lines,
            selected_line,
            task_rows,
        };
    }
    for (title, summaries) in [
        (t.background_list_running, &list.running),
        (t.background_list_finished, &list.finished),
    ] {
        if summaries.is_empty() {
            continue;
        }
        lines.push(crate::render::section_header_line(
            title,
            Some(summaries.len()),
            None,
            theme,
            width,
        ));
        for summary in summaries {
            let key = summary.id.as_key().to_string();
            let on = selected == Some(summary.id.as_key());
            if on {
                selected_line = Some(lines.len());
            }
            let paint = crate::render::row_paint(state, &key, on, focused);
            let row = background_list_row(summary, exit_code_for(state, &key), paint, width, theme);
            for line in row {
                let line_index = lines.len();
                task_rows.push((line_index, key.clone()));
                lines.push(line);
            }
        }
    }
    BackgroundListBody {
        lines,
        selected_line,
        task_rows,
    }
}

/// One job row in the shared list grammar. The status glyph carries the state
/// ink, the duration/exit code is the right meta, and the label yields first.
fn background_list_row(
    summary: &crate::activity::ActivitySummary,
    exit_code: Option<i32>,
    paint: crate::render::RowPaint,
    width: usize,
    theme: &Theme,
) -> Vec<Line<'static>> {
    use crate::activity::ActivityStatus;
    let dur = crate::activity::duration_text(summary);
    let meta = match exit_code {
        Some(code) => format!("EXIT {code}  {dur}"),
        None => dur,
    };
    let tone = match summary.status {
        ActivityStatus::Running | ActivityStatus::Waiting => crate::render::RowTone::Info,
        ActivityStatus::Completed => crate::render::RowTone::Success,
        ActivityStatus::Failed => crate::render::RowTone::Error,
        ActivityStatus::Stopped => crate::render::RowTone::Muted,
        ActivityStatus::Interrupted
        | ActivityStatus::Unreported
        | ActivityStatus::Lost
        | ActivityStatus::Conflict => crate::render::RowTone::Warning,
    };
    let row = crate::render::ListRow::new(truncate_display(&summary.title, width))
        .status(crate::activity::activity_glyph(summary.status), tone)
        .meta(meta);
    crate::render::list_row_lines(&row, paint, theme, width)
}

/// A terminal task's exit code, read from the projection the detail pane also
/// reads. `None` while running and for a stop the runtime reported as `Killed`
/// without a code.
fn exit_code_for(state: &AppState, task_id: &str) -> Option<i32> {
    state
        .background_task_labels
        .get(task_id)
        .and_then(|chrome| chrome.exit_code)
}

/// The Detail Page's interaction hint. Every Detail Page reads `Esc 返回`; a
/// task the runtime can still stop adds `x 停止`; the background follow chip
/// lives here rather than in the body so it never scrolls away from the output
/// it describes.
pub(crate) fn activity_footer_hint(
    state: &AppState,
    id: &crate::activity::ActivityId,
    summary: &crate::activity::ActivitySummary,
    t: &crate::i18n::UiText,
) -> String {
    use crate::activity::{ActivityId, ActivityStatus};
    let running = matches!(
        summary.status,
        ActivityStatus::Running | ActivityStatus::Waiting
    );
    // A child can always be cancelled. A background task only advertises the
    // stop while the runtime still holds it running — a terminal one has
    // nothing to stop, and the footer must not promise a key that does nothing.
    let stoppable = running
        && match id {
            ActivityId::Child(_) => true,
            ActivityId::Background(task_id) => state
                .background_task_labels
                .get(task_id)
                .is_some_and(|c| c.is_running()),
            // Not an activity: the Team row is an entry, never a detail page.
            ActivityId::Team => false,
        };
    let mut hint = t.activity_esc.to_string();
    if stoppable {
        hint.push_str(" · ");
        hint.push_str(t.activity_stop);
    }
    if let ActivityId::Background(task_id) = id
        && state
            .background_task_labels
            .get(task_id)
            .is_some_and(|c| !c.output.trim().is_empty())
    {
        let chip = if state.activity_view.follow {
            t.activity_follow_on.to_string()
        } else if state.activity_view.unread > 0 {
            format!(
                "{} · {}",
                t.activity_follow_paused,
                t.activity_new_lines
                    .replace("{}", &state.activity_view.unread.to_string())
            )
        } else {
            t.activity_follow_paused.to_string()
        };
        hint.push_str(" · ");
        hint.push_str(&chip);
    }
    hint.push_str(" · ");
    hint.push_str(t.activity_hint_scroll);
    hint
}

/// The Detail Page body, without chrome. Pure (no Frame, no scroll state) so
/// renderer tests assert the exact content at a given width.
fn activity_screen_lines(
    state: &AppState,
    id: &crate::activity::ActivityId,
    summary: &crate::activity::ActivitySummary,
    width: usize,
    theme: &Theme,
    t: &crate::i18n::UiText,
) -> Vec<Line<'static>> {
    use crate::activity::ActivityId;
    let mut lines: Vec<Line<'static>> = Vec::new();
    // The object itself owns the strongest ink: the page exists to name it.
    lines.push(Line::from(Span::styled(
        truncate_display(&summary.title, width.max(8)),
        Style::default()
            .fg(theme.text.primary)
            .add_modifier(Modifier::BOLD),
    )));
    let (status_text, status_style) = activity_status_text(state, id, summary, t, theme);
    let glyph = crate::activity::activity_glyph(summary.status);
    lines.push(Line::from(Span::styled(
        format!(
            "{glyph} {status_text} · {}",
            crate::activity::duration_text(summary)
        ),
        status_style,
    )));
    match id {
        ActivityId::Background(task_id) => {
            background_detail_body(state, task_id, summary, width, theme, t, &mut lines)
        }
        ActivityId::Child(child_id) => {
            child_detail_body(state, child_id, summary, width, theme, t, &mut lines)
        }
        // The Team row opens the Team page; it has no detail body of its own.
        ActivityId::Team => {}
    }
    lines
}

/// Status word + ink for one activity, including the typed stop reason and a
/// background task's exit code. Shared by every Detail Page so the wording can
/// never drift from the summary projection.
fn activity_status_text(
    state: &AppState,
    id: &crate::activity::ActivityId,
    summary: &crate::activity::ActivitySummary,
    t: &crate::i18n::UiText,
    theme: &Theme,
) -> (String, Style) {
    use crate::activity::{ActivityId, ActivityStatus};
    let mut text = match summary.status {
        ActivityStatus::Running => t.wait_target_running.to_string(),
        ActivityStatus::Waiting => t.sub_agent_waiting.to_string(),
        ActivityStatus::Completed => t.title_completed.to_string(),
        // A child stopped at a bound did not FAIL — it did not finish.
        ActivityStatus::Failed if child_stopped_at_a_bound(state, id) => {
            t.sub_agent_incomplete.to_string()
        }
        ActivityStatus::Failed => t.title_failed.to_string(),
        // A stopped task did not fail: user/agent cancel or session cleanup.
        // Its own word, never the failure branch.
        ActivityStatus::Stopped => t.background_status_stopped.to_string(),
        // The hosting boot ended without a terminal fact: the process may have
        // died with it. Never folded into completed, failed, or stopped.
        ActivityStatus::Lost => t.background_status_lost.to_string(),
        // The id matches more than one durable start; no outcome is attributed.
        ActivityStatus::Conflict => t.background_status_conflict.to_string(),
        ActivityStatus::Interrupted => t.sub_agent_interrupted.to_string(),
        ActivityStatus::Unreported => t.sub_agent_unreported.to_string(),
    };
    let style = match summary.status {
        ActivityStatus::Running | ActivityStatus::Waiting => {
            Style::default().fg(theme.accent.primary)
        }
        ActivityStatus::Completed => Style::default().fg(theme.status.success),
        ActivityStatus::Failed => Style::default().fg(theme.status.error),
        // Stopped is neutral, not alarming: it yields to failed and to a live
        // running accent.
        ActivityStatus::Stopped => Style::default().fg(theme.text.secondary),
        ActivityStatus::Interrupted
        | ActivityStatus::Unreported
        | ActivityStatus::Lost
        | ActivityStatus::Conflict => Style::default().fg(theme.status.warning),
    };
    match id {
        ActivityId::Background(task_id) => {
            if let Some(chrome) = crate::activity::background_chrome(state, task_id) {
                // Readiness observed while the process keeps running. It is a
                // separate fact from the outcome, and it never replaces it.
                if chrome.is_ready() {
                    text.push_str(&format!(" · {}", t.background_status_ready));
                }
                if let Some(code) = chrome.exit_code {
                    text.push_str(&format!(" · exit {code}"));
                }
            }
        }
        ActivityId::Team => {}
        // How it ended is the question the detail page exists to answer.
        ActivityId::Child(child_id) => {
            if let Some(reason) = state
                .team
                .children
                .iter()
                .find(|c| &c.id == child_id)
                .and_then(|c| crate::multi_agent::child_stop_label(c.stop, c.limit, t))
            {
                text.push_str(&format!(" · {reason}"));
            }
        }
    }
    (text, style)
}

/// A background task's body: the command it runs and its retained output, each
/// under its own section. Output is real (the task projection's retained tail);
/// when none has arrived the section says so in place rather than leaving the
/// page's left edge bare.
fn background_detail_body(
    state: &AppState,
    task_id: &str,
    summary: &crate::activity::ActivitySummary,
    width: usize,
    theme: &Theme,
    t: &crate::i18n::UiText,
    lines: &mut Vec<Line<'static>>,
) {
    let dim = Style::default().fg(theme.text.muted);
    let text = Style::default().fg(theme.text.primary);
    lines.push(Line::from(""));
    lines.push(section_line(t.activity_command_label, theme));
    lines.push(detail_line(format!("$ {}", summary.title), text, width));
    lines.push(Line::from(""));
    lines.push(section_line(t.activity_output_label, theme));
    let chrome = crate::activity::background_chrome(state, task_id);
    let output = chrome.map(|c| c.output.as_str()).unwrap_or("");
    if output.trim().is_empty() {
        lines.push(detail_line(t.activity_no_output.to_string(), dim, width));
        return;
    }
    for raw in output.lines() {
        let line = sanitize_terminal_line(raw);
        lines.push(detail_line(
            line,
            Style::default().fg(theme.text.secondary),
            width,
        ));
    }
}

/// The Background Tasks page's detail pane: identity + runtime facts, then the
/// task's real retained output. The facts come from the same projection the
/// list uses, so the two panes can never disagree about a task's state.
fn background_detail_header_lines(
    state: &AppState,
    summary: &crate::activity::ActivitySummary,
    task_id: &str,
    width: usize,
    theme: &Theme,
    t: &crate::i18n::UiText,
) -> Vec<Line<'static>> {
    use crate::activity::ActivityStatus;
    let mut lines: Vec<Line<'static>> = Vec::new();
    let (status_text, status_style) = activity_status_text(
        state,
        &crate::activity::ActivityId::Background(task_id.to_string()),
        summary,
        t,
        theme,
    );
    let glyph = crate::activity::activity_glyph(summary.status);
    let status_w = unicode_width::UnicodeWidthStr::width(status_text.as_str()) + 4;
    let label = truncate_display(&summary.title, width.saturating_sub(status_w));
    lines.push(Line::from(vec![
        Span::styled(
            label,
            Style::default()
                .fg(theme.text.primary)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw("  "),
        Span::styled(format!("{glyph} {status_text}"), status_style),
    ]));

    let chrome = crate::activity::background_chrome(state, task_id);
    let mut facts: Vec<String> = Vec::new();
    if let Some(pid) = chrome.and_then(|c| c.pid) {
        facts.push(format!("{} {pid}", t.background_meta_pid));
    }
    facts.push(format!(
        "{} {}",
        t.background_meta_elapsed,
        crate::activity::duration_text(summary)
    ));
    match summary.status {
        ActivityStatus::Running | ActivityStatus::Waiting => {
            let freshness = match chrome.and_then(|c| c.last_output_at) {
                Some(at) => t.background_meta_last_output.replace(
                    "{}",
                    &crate::status_line::fmt_elapsed(at.elapsed().as_secs()),
                ),
                None => t.background_meta_no_output.to_string(),
            };
            facts.push(freshness);
        }
        _ => {
            if let Some(code) = chrome.and_then(|c| c.exit_code) {
                facts.push(format!("{} {code}", t.background_meta_exit));
            }
        }
    }
    lines.push(Line::from(Span::styled(
        format!(
            "{}{}",
            crate::layout::DETAIL_BODY_INDENT,
            truncate_display(&facts.join(" · "), content_width(width))
        ),
        Style::default().fg(theme.text.muted),
    )));
    lines
}

fn background_detail_pane_lines(
    state: &AppState,
    summary: &crate::activity::ActivitySummary,
    task_id: &str,
    width: usize,
    theme: &Theme,
    t: &crate::i18n::UiText,
) -> Vec<Line<'static>> {
    let mut lines = background_detail_header_lines(state, summary, task_id, width, theme, t);
    let chrome = crate::activity::background_chrome(state, task_id);
    lines.push(Line::from(""));
    lines.push(section_line(t.activity_command_label, theme));
    for row in wrap(
        &format!("$ {}", sanitize_terminal_line(&summary.title)),
        content_width(width).max(1),
    ) {
        lines.push(detail_line(
            row,
            Style::default().fg(theme.text.primary),
            width,
        ));
    }
    lines.push(Line::from(""));
    lines.push(section_line(t.activity_output_label, theme));
    let output = chrome.map(|c| c.output.as_str()).unwrap_or("");
    if output.trim().is_empty() {
        lines.push(detail_line(
            t.activity_no_output.to_string(),
            Style::default().fg(theme.text.muted),
            width,
        ));
        return lines;
    }
    for raw in output.lines() {
        lines.extend(background_output_lines(raw, width, theme));
    }
    lines
}

/// One retained output line. The runtime tags every chunk with its stream
/// (`[stdout] ` / `[stderr] `); stderr and the truncation marker must stay
/// visible, so they are styled instead of being flattened into stdout.
fn background_output_lines(raw: &str, width: usize, theme: &Theme) -> Vec<Line<'static>> {
    let line = sanitize_terminal_line(raw);
    let stderr = line.starts_with("[stderr] ");
    let text = line.strip_prefix("[stdout] ").unwrap_or(&line);
    let style = if stderr {
        Style::default()
            .fg(theme.status.error)
            .add_modifier(Modifier::BOLD)
    } else if line.starts_with('…') {
        Style::default().fg(theme.text.muted)
    } else {
        Style::default().fg(theme.text.secondary)
    };
    wrap(text, content_width(width).max(1))
        .into_iter()
        .map(|row| detail_line(row, style, width))
        .collect()
}

/// A sub-agent's body. The semantic task, then either the running call or the
/// settled result, then the folded activity. Capability facts (profile,
/// read-only, usage) are demoted to one muted metadata line: they are useful,
/// but they are not the answer the reader came for.
fn child_detail_body(
    state: &AppState,
    child_id: &str,
    summary: &crate::activity::ActivitySummary,
    width: usize,
    theme: &Theme,
    t: &crate::i18n::UiText,
    lines: &mut Vec<Line<'static>>,
) {
    use crate::activity::ActivityStatus;
    let dim = Style::default().fg(theme.text.muted);
    let text = Style::default().fg(theme.text.primary);
    let Some(child) = state.team.children.iter().find(|c| c.id == child_id) else {
        lines.push(Line::from(""));
        lines.push(detail_line(t.activity_stale.to_string(), dim, width));
        return;
    };
    if let Some(meta) = child_metadata_line(child, t) {
        lines.push(Line::from(Span::styled(meta, dim)));
    }
    // The goal: the semantic title the runtime fixed at spawn, else the
    // purpose (the same text the transcript head already names).
    let goal = child
        .title
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| (!child.purpose.trim().is_empty()).then_some(child.purpose.as_str()));
    if let Some(goal) = goal {
        lines.push(Line::from(""));
        lines.push(section_line(t.activity_goal, theme));
        lines.push(detail_line(goal.to_string(), text, width));
    }
    let paths = crate::presentation::path::PathDisplay::from_state(state);
    let settled = !matches!(
        summary.status,
        ActivityStatus::Running | ActivityStatus::Waiting
    );
    let block = state.transcript.items().iter().find_map(|item| match item {
        crate::transcript::TranscriptItem::SubAgent(b) if b.id == child_id => Some(b),
        _ => None,
    });
    if settled {
        // Prefer the runtime's own final message. A settled child with none
        // falls back to its contribution projection — never an invented
        // "result" harvested from tool logs.
        let result = block
            .filter(|b| !b.detail.trim().is_empty())
            .map(|b| sub_agent_detail(b.detail.trim(), t))
            .or_else(|| crate::multi_agent::contribution_line(child, t));
        if let Some(result) = result.filter(|s| !s.trim().is_empty()) {
            lines.push(Line::from(""));
            lines.push(section_line(t.activity_result, theme));
            for row in wrap(&result, content_width(width)) {
                lines.push(detail_line(row, text, width));
            }
        }
    } else if let Some(current) = child_current_line(child, state.locale, t, &paths) {
        lines.push(Line::from(""));
        lines.push(section_line(t.activity_current, theme));
        lines.push(detail_line(current, text, width));
    }
    lines.push(Line::from(""));
    lines.push(section_line(t.activity_steps, theme));
    let avail = content_width(width);
    let activity = crate::activity_stream::child_activity_lines(
        &child.activity,
        theme,
        state.locale,
        t,
        &paths,
        !settled,
        avail,
    );
    for line in activity {
        lines.push(prefix_indent(line, crate::layout::DETAIL_BODY_INDENT));
    }
}

/// The current call of a running child, in the same user language the main
/// activity stream uses. Falls back to the raw `recent_step` only when no typed
/// call has arrived.
fn child_current_line(
    child: &crate::multi_agent::ChildAgentView,
    locale: crate::i18n::Locale,
    t: &crate::i18n::UiText,
    paths: &crate::presentation::path::PathDisplay,
) -> Option<String> {
    if let Some(call) = child.activity.last() {
        let action = crate::tool_cell::tool_action_label_for(&call.tool, locale);
        let summary =
            crate::tool_cell::tool_summary_for_width(&call.tool, &call.arguments, t, paths, None);
        return Some(if summary.is_empty() {
            action
        } else {
            format!("{action} {summary}")
        });
    }
    child.recent_step.clone().filter(|s| !s.trim().is_empty())
}

/// One muted metadata line for a child: the capability bounds and usage. The
/// declared agent already rides on the identity line, so only a profile with no
/// agent name is repeated here.
fn child_metadata_line(
    child: &crate::multi_agent::ChildAgentView,
    t: &crate::i18n::UiText,
) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();
    if child.agent_name.is_none()
        && let Some(profile) = child.profile_id.as_deref().filter(|p| !p.trim().is_empty())
    {
        parts.push(profile.to_string());
    }
    if child.read_only {
        parts.push(t.inspector_read_only.to_string());
    }
    if child.input_tokens > 0 || child.output_tokens > 0 {
        parts.push(format!(
            "↑ {} · ↓ {}",
            crate::status_line::fmt_tokens(child.input_tokens),
            crate::status_line::fmt_tokens(child.output_tokens)
        ));
    }
    (!parts.is_empty()).then(|| parts.join(" · "))
}

/// A section title at the page gutter.
fn section_line(title: &str, theme: &Theme) -> Line<'static> {
    Line::from(Span::styled(
        title.to_string(),
        Style::default()
            .fg(theme.text.secondary)
            .add_modifier(Modifier::BOLD),
    ))
}

/// A section body row at [`crate::layout::DETAIL_BODY_INDENT`], truncated to
/// the section's own width so a long value never overruns the right gutter.
fn detail_line(value: impl Into<String>, style: Style, width: usize) -> Line<'static> {
    let value = value.into();
    let avail = content_width(width);
    Line::from(Span::styled(
        format!(
            "{}{}",
            crate::layout::DETAIL_BODY_INDENT,
            truncate_display(&value, avail)
        ),
        style,
    ))
}

/// Prefix an already-built line with the shared detail indent.
fn prefix_indent(line: Line<'static>, indent: &str) -> Line<'static> {
    let mut spans = Vec::with_capacity(line.spans.len() + 1);
    spans.push(Span::raw(indent.to_string()));
    spans.extend(line.spans);
    Line::from(spans)
}

/// Columns available to a section body once the detail indent is spent.
fn content_width(width: usize) -> usize {
    width
        .saturating_sub(crate::layout::DETAIL_BODY_INDENT.len())
        .max(4)
}

#[cfg(test)]
pub(crate) use crate::tool_cell::tool_action_label;
#[cfg(test)]
pub(crate) use crate::tool_cell::tool_summary;
pub(crate) use crate::tool_cell::tool_summary_for_width;

mod footer;
mod panes;
mod screens;
pub(crate) mod text;
pub(crate) mod transcript_lines;

pub(crate) use footer::key_hint_line;
pub(crate) use footer::user_turn_summaries;
pub(crate) use transcript_lines::{
    USER_SHELL_STOP_ZONE, paint_reasoning_rail, reasoning_rail_rows, sub_agent_detail,
    turn_end_marker, user_shell_lines_with_copy, user_shell_output_room,
};
pub use transcript_lines::{
    assistant_render, assistant_split, item_is_final, item_render, items_need_gap,
    sub_agent_tree_lines,
};

pub(crate) use panes::pad_line_to_width;
pub(crate) use panes::{
    KeyValueRow, ListRow, ListStateBlock, ListStateKind, RowHitSpec, RowPaint, RowTone,
    key_value_lines, list_row_lines, list_scroll_offset, list_state_lines, paint_scrollbar,
    paint_split_divider, render_list_focused, render_list_rows, render_list_rows_with_spans,
    render_pane_at_offset, render_rows_at_offset, render_scrolled, row_paint, section_header_line,
};
pub(crate) use text::{pad_display, sanitize_terminal_line, truncate_display, wrap};

pub(crate) use footer::{
    COMPOSER_MAX_ROWS, SHELL_COMPLETION_MAX_ROWS, composer_box_lines, composer_visible_rows,
    publish_image_chip_hits, render_attachments, render_shell_completion, render_slash_popup,
};
use screens::{
    render_diff_screen, render_foreign_sessions_screen, render_help_screen, render_sessions_screen,
};

/// Render the whole screen.
///
/// Conversation uses the workbench layout (Header / Conversation viewport /
/// Plan / Input / Footer). Other screens keep the classic full-screen panes.
pub fn render(frame: &mut Frame, state: &mut AppState) {
    state.tool_gallery.begin_frame();
    crate::pending_steer::clear_hits(state);
    state.plan_hit = None;
    state.background_stop_hits.clear();
    state.background_list_hits.clear();
    // Every page republishes its own row hits, so a page that publishes none
    // leaves none behind: a click can only ever land on what this frame drew.
    if let Some(previous) = state.page_split.take()
        && previous.screen != state.active_screen
    {
        state.page_focus = crate::layout::SplitFocus::Primary;
        state.page_scroll = 0;
    }
    state.screen_rows.clear();
    if state
        .list_hover
        .as_ref()
        .is_some_and(|hover| hover.screen != state.active_screen)
    {
        state.list_hover = None;
    }
    state.back_hit = None;
    state.modal_chrome = false;
    state.modal_named = false;
    // Keep the last page hint for one frame: geometry is computed before the
    // page draws, and the footer height must not collapse to a single row on
    // every frame just because this frame's hint has not been collected yet.
    // The page overwrites it during the same draw.
    state.workspace_hits = crate::workspace::Hits::default();
    state.background_list_rect = None;
    state.background_output_rect = None;
    let area = frame.area();
    if area.width == 0 || area.height == 0 {
        // A vanished frame still has to release a Kitty placement. Cells
        // cannot erase one.
        crate::image_preview::paint(frame, state);
        return;
    }
    state.theme.paint_canvas(frame, area);

    if state.active_screen == Screen::Conversation || state.active_screen == Screen::Memory {
        // The side thread is a surface of its own, not a card over the main
        // workbench: it owns the viewport and the composer while focused.
        if state.surface == crate::btw::SurfaceFocus::Btw {
            crate::btw::render(frame, area, state);
        } else {
            crate::workbench::render_workbench(frame, state);
        }
        // On the transcript, under a later panel. Closed previews still run
        // so a Kitty placement is deleted; cells cannot erase one.
        crate::image_preview::paint(frame, state);
        // A `/update` in flight owns the foreground until it finishes; drawn
        // over the workbench so the user can still see the task behind it.
        if let Some(view) = &state.update {
            crate::update::render_panel(frame, area, view, &state.theme, state.t());
        }
        screens::render_history_search(frame, area, state);
        // Memory is an observational overlay over the conversation: the
        // transcript and composer stay where they are, and an interrupting
        // runtime overlay (approval/clarification) draws above it once the
        // reducer gives that overlay the keys.
        if state.active_screen == Screen::Memory && state.overlay.is_none() {
            crate::memory::render_overlay(frame, area, state);
        }
        // Conversation keeps the inline decision card drawn by the workbench.
        // Memory is an independent host, so its decisions use the framed
        // secondary form. A side thread does not host a main-surface decision:
        // the overlay waits for the user to return, exactly as it did before.
        if state.active_screen == Screen::Memory
            && let Some(overlay) = &state.overlay
        {
            state.list_hover = None;
            crate::overlay::render_modal_overlay(frame, area, overlay, &state.theme, state.locale);
        }
        return;
    }

    // Every other screen is a modal over the live workbench. The page keeps
    // its own body and paints into the modal's content rect. The draft, the
    // transcript scroll and the running turn stay on the workbench underneath.
    crate::workbench::render_workbench(frame, state);
    let geom = crate::workspace::frame_geom_for(state, area);
    crate::workspace::paint(frame, state, &geom);
    state.screen_rows.clear();
    let area = geom.content;
    match state.active_screen {
        Screen::Conversation => unreachable!(),
        Screen::Memory => unreachable!("memory renders as an overlay over the conversation"),
        Screen::Tools => render_tools_screen(frame, area, state),
        Screen::Diff => render_diff_screen(frame, area, state),
        Screen::Find => crate::find::render::render_screen(frame, area, state),
        Screen::Sessions => render_sessions_screen(frame, area, state),
        Screen::ForeignSessions => render_foreign_sessions_screen(frame, area, state),
        Screen::Activity => render_activity_screen(frame, area, state),
        Screen::ActivityList => render_background_list_screen(frame, area, state),
        Screen::Team => render_team_screen(frame, area, state),
        Screen::Issue => render_issue_screen(frame, area, state),
        Screen::Plan => render_plan_screen(frame, area, state),
        Screen::PendingSteer => crate::pending_steer::render_detail(frame, area, state),
        Screen::Review => render_review_screen(frame, area, state),
        Screen::Goal => render_goal_screen(frame, area, state),
        Screen::Help => render_help_screen(frame, area, state),
        Screen::Doctor => crate::doctor::render_screen(frame, area, state),
        Screen::Mcp => crate::mcp::render_screen(frame, area, state),
        Screen::Settings => crate::settings::render_screen(frame, area, state),
        Screen::Tasks => crate::tasks::render_screen(frame, area, state),
        Screen::Trace => crate::observability::render_trace_screen(frame, area, state),
        Screen::Context => crate::context::render_stats_screen(frame, area, state),
        Screen::Clean => crate::clean::render_clean_screen(frame, area, state),
        Screen::Trust => crate::trust::render_screen(frame, area, state),
        Screen::Skills => crate::skills::render_screen(frame, area, state),
        Screen::Agents => crate::agents_view::render_screen(frame, area, state),
        Screen::Schedules => crate::schedules::render_screen(frame, area, state),
        Screen::Output => render_output_screen(frame, area, state),
    }
    crate::workspace::paint_footer(frame, state, &geom);
    paint_activity_stop_on_footer(frame, state, &geom);
    if let Some(overlay) = &state.overlay {
        state.list_hover = None;
        crate::overlay::render_modal_overlay(frame, area, overlay, &state.theme, state.locale);
    }
    // A modal covers the transcript. Release a preview the previous frame placed.
    crate::image_preview::paint(frame, state);
}

fn latest_plan(state: &AppState) -> Option<&leveler_client_protocol::UiPlan> {
    state.plan.as_ref().or_else(|| {
        state
            .transcript
            .items()
            .iter()
            .rev()
            .find_map(|item| match item {
                crate::transcript::TranscriptItem::Plan(plan) => Some(plan),
                _ => None,
            })
    })
}

fn render_goal_screen(frame: &mut Frame, area: Rect, state: &mut AppState) {
    let t = state.t();
    let page = crate::secondary::SecondaryPage {
        title: t.goal_detail_title,
        status: crate::secondary::main_status_spans(state, area.width as usize),
        hint: t.goal_detail_hint,
    };
    let layout = crate::secondary::page_layout(state, area, 0);
    crate::secondary::draw_header(frame, state, &layout, &page);
    crate::secondary::draw_footer(frame, state, &layout, &page);
    let theme = &state.theme;
    let body = layout.content;
    if body.width == 0 || body.height == 0 {
        return;
    }
    let lines = goal_detail_lines(
        state.active_goal.as_ref(),
        latest_plan(state),
        body.width as usize,
        theme,
        t,
    );
    render_scrolled(frame, body, state, lines);
}

fn goal_detail_lines(
    goal: Option<&crate::active_goal::ActiveGoal>,
    plan: Option<&leveler_client_protocol::UiPlan>,
    width: usize,
    theme: &Theme,
    t: &crate::i18n::UiText,
) -> Vec<Line<'static>> {
    let Some(goal) = goal else {
        return vec![Line::from(Span::styled(
            t.goal_detail_empty.to_string(),
            Style::default().fg(theme.text.muted),
        ))];
    };
    let now = std::time::Instant::now();
    let phase_label = match goal.phase() {
        crate::active_goal::GoalPhase::Running => t.goal_phase_running,
        crate::active_goal::GoalPhase::Paused => t.goal_phase_paused,
        crate::active_goal::GoalPhase::Resuming => t.goal_phase_resuming,
        crate::active_goal::GoalPhase::Completed => t.goal_phase_completed,
        crate::active_goal::GoalPhase::Failed => t.goal_phase_failed,
    };
    let phase_tone = match goal.phase() {
        crate::active_goal::GoalPhase::Running => crate::render::RowTone::Info,
        crate::active_goal::GoalPhase::Paused => crate::render::RowTone::Warning,
        crate::active_goal::GoalPhase::Resuming => crate::render::RowTone::Info,
        crate::active_goal::GoalPhase::Completed => crate::render::RowTone::Success,
        crate::active_goal::GoalPhase::Failed => crate::render::RowTone::Error,
    };
    let mut lines = vec![
        crate::render::section_header_line(
            t.goal_detail_objective_section,
            None,
            None,
            theme,
            width,
        ),
        Line::default(),
    ];
    let objective = if goal.objective().trim().is_empty() {
        goal.title()
    } else {
        goal.objective()
    };
    let safe_objective = objective
        .split('\n')
        .map(sanitize_terminal_line)
        .collect::<Vec<_>>()
        .join("\n");
    lines.extend(
        wrap(&safe_objective, width.max(1))
            .into_iter()
            .map(|row| Line::from(Span::styled(row, Style::default().fg(theme.text.primary)))),
    );
    lines.push(Line::default());
    lines.push(crate::render::section_header_line(
        t.goal_detail_status_section,
        None,
        None,
        theme,
        width,
    ));
    lines.extend(crate::render::key_value_lines(
        &[
            crate::render::KeyValueRow::new(t.goal_detail_status_label, phase_label)
                .tone(phase_tone),
            crate::render::KeyValueRow::new(
                t.goal_detail_elapsed_label,
                crate::status_line::fmt_elapsed(goal.elapsed_at(now).as_secs()),
            ),
        ],
        width,
        theme,
    ));
    if let Some(plan) = plan.filter(|plan| !plan.steps.is_empty()) {
        let (done, total) = crate::workbench::plan_done_total(plan);
        lines.push(Line::default());
        lines.push(crate::render::section_header_line(
            t.goal_detail_plan_section,
            None,
            None,
            theme,
            width,
        ));
        let progress = if matches!(
            goal.phase(),
            crate::active_goal::GoalPhase::Running | crate::active_goal::GoalPhase::Resuming
        ) {
            t.plan_n_done
                .replace("{done}", &done.to_string())
                .replace("{total}", &total.to_string())
        } else {
            t.plan_last_recorded
                .replace("{done}", &done.to_string())
                .replace("{total}", &total.to_string())
        };
        lines.push(Line::from(Span::styled(
            progress,
            Style::default().fg(theme.text.secondary),
        )));
        lines.push(Line::default());
        lines.extend(plan_steps_lines(plan, width, theme, t));
        if let Some(history) = crate::workbench::plan_history_label(plan, t) {
            lines.push(Line::from(Span::styled(
                history,
                Style::default().fg(theme.text.muted),
            )));
        }
    }
    lines
}

/// The Issue page: every active session issue with its own real detail.
///
/// A row is one interaction: clicking it (or Enter) selects it and toggles its
/// expansion, `▸`/`▾`. Expanded, a failed turn shows its typed machine detail
/// in place; a version mismatch shows both build identities. Read-only
/// otherwise. Every painted row publishes its hit, so the mouse acts on
/// exactly what is on screen.
fn render_issue_screen(frame: &mut Frame, area: Rect, state: &mut AppState) {
    let t = state.t();
    let page = crate::secondary::SecondaryPage {
        title: t.issue_page_title,
        status: crate::secondary::main_status_spans(state, area.width as usize),
        hint: t.issue_page_hint,
    };
    let layout = crate::secondary::page_layout(state, area, 0);
    crate::secondary::draw_header(frame, state, &layout, &page);
    crate::secondary::draw_footer(frame, state, &layout, &page);
    let body = layout.content;
    state.issue_row_hits.clear();
    if body.width == 0 || body.height == 0 {
        return;
    }
    let issues = crate::issue::active_issues(state);
    let view = issue_page_view(state, &issues, body.width as usize);
    // Follow the cursor when it MOVES — the rule every other list page gets
    // from `list_scroll_offset` — without stealing the wheel: a scroll the user
    // asked for is theirs, and undoing it on the next frame would make the
    // wheel unusable. A row the cursor left behind, though, is a selection
    // nobody can see.
    let selected_line = state
        .issue_selected
        .as_deref()
        .and_then(|key| view.rows.iter().find(|(_, k)| k == key).map(|(l, _)| *l));
    if selected_line != state.issue_selected_line {
        state.issue_selected_line = selected_line;
        if let Some(line) = selected_line {
            let height = body.height as usize;
            if line < state.screen_scroll {
                state.screen_scroll = line;
            } else if line >= state.screen_scroll.saturating_add(height) {
                state.screen_scroll = (line + 1).saturating_sub(height);
            }
        }
    }
    // Publish exactly the painted rows: a row scrolled out of the viewport owns
    // no hit, and a resize republishes against the new geometry on the next
    // frame.
    //
    // The `line < scroll` guard comes FIRST and the row arithmetic is checked:
    // computing a row's screen line before knowing the row is on screen is how
    // a scroll subtracts past zero and wraps the rectangle onto a neighbouring
    // row (or panics outright in a debug build).
    let max = view.lines.len().saturating_sub(body.height as usize);
    let scroll = state.screen_scroll.min(max);
    let bottom = body.y.saturating_add(body.height);
    let right = body.x.saturating_add(body.width);
    for (line, key) in &view.rows {
        if *line < scroll {
            continue;
        }
        let Ok(offset) = u16::try_from(*line - scroll) else {
            continue;
        };
        let Some(y) = body.y.checked_add(offset) else {
            continue;
        };
        if y >= bottom {
            continue;
        }
        state.issue_row_hits.push((y, body.x, right, key.clone()));
    }
    render_scrolled(frame, body, state, view.lines);
}

/// The Issue page's body: its lines plus the hit geometry of what is painted.
struct IssuePageView {
    lines: Vec<Line<'static>>,
    rows: Vec<(usize, String)>,
}

fn issue_page_view(
    state: &AppState,
    issues: &[crate::issue::Issue],
    width: usize,
) -> IssuePageView {
    let theme = &state.theme;
    let t = state.t();
    let mut view = IssuePageView {
        lines: Vec::new(),
        rows: Vec::new(),
    };
    if issues.is_empty() {
        view.lines.extend(crate::render::list_state_lines(
            crate::render::ListStateBlock {
                kind: crate::render::ListStateKind::Empty,
                message: t.issue_page_empty,
                detail: None,
            },
            theme,
            width,
        ));
        return view;
    }
    let selected = state.issue_selected.as_deref();
    const ISSUE_DETAIL_INDENT: usize = 6;
    for issue in issues {
        let expanded = crate::issue::is_expanded(state, &issue.key);
        let (glyph, tone) = match issue.kind {
            crate::issue::IssueKind::TurnFailure => ("✕", crate::render::RowTone::Error),
            crate::issue::IssueKind::RuntimeVersion => ("⟳", crate::render::RowTone::Warning),
        };
        let is_selected = selected == Some(issue.key.as_str());
        let row = crate::render::ListRow::new(issue.label.clone())
            .status(glyph, tone)
            .fold(expanded);
        let paint = crate::render::row_paint(state, &issue.key, is_selected, true);
        let row_lines = crate::render::list_row_lines(&row, paint, theme, width);
        view.rows.push((view.lines.len(), issue.key.clone()));
        view.lines.extend(row_lines);
        if !expanded {
            view.lines.push(Line::from(""));
            continue;
        }
        let indent = " ".repeat(ISSUE_DETAIL_INDENT);
        let mut detail_lines = Vec::new();
        match issue.kind {
            crate::issue::IssueKind::TurnFailure => {
                if let Some(meta) = &issue.meta {
                    detail_lines.push(format!("{indent}{meta}"));
                }
                if let Some(detail) = &issue.detail {
                    for row in detail.lines() {
                        detail_lines.push(format!("{indent}{row}"));
                    }
                }
            }
            crate::issue::IssueKind::RuntimeVersion => {
                if let Some(meta) = &issue.meta {
                    detail_lines.push(format!("{indent}{meta}"));
                }
            }
        }
        for line in detail_lines {
            view.rows.push((view.lines.len(), issue.key.clone()));
            view.lines.push(Line::from(Span::styled(
                crate::render::text::truncate_display(
                    &crate::render::text::sanitize_terminal_line(&line),
                    width,
                ),
                Style::default().fg(theme.text.muted),
            )));
        }
    }
    view
}

/// Full Plan page opened from the workbench's one-line summary. It reads the
/// same active plan as the summary; if the turn settles while this page is
/// open, the exact plan just archived in the transcript remains readable until
/// the user returns.
fn render_review_screen(frame: &mut Frame, area: Rect, state: &mut AppState) {
    let t = state.t();
    let page = crate::secondary::SecondaryPage {
        title: t.review.report_title,
        status: crate::secondary::main_status_spans(state, area.width as usize),
        hint: t.review.report_hint,
    };
    let layout = crate::secondary::page_layout(state, area, 0);
    crate::secondary::draw_header(frame, state, &layout, &page);
    crate::secondary::draw_footer(frame, state, &layout, &page);
    let body = layout.content;
    if body.width == 0 || body.height == 0 {
        return;
    }
    let theme = &state.theme;
    let lines = match &state.review_report {
        Some(report) => review_page_lines(report, body.width as usize, theme, t),
        None => vec![Line::from(Span::styled(
            t.workspace.review_empty.to_string(),
            Style::default().fg(theme.text.secondary),
        ))],
    };
    render_scrolled(frame, body, state, lines);
}

/// The independent Review page: the same durable report as the inline
/// conversation message, with its existing section headings promoted to the
/// shared Section rule and a real count where the report owns one. The inline
/// composition is deliberately not changed by this projection.
fn review_page_lines(
    report: &leveler_client_protocol::UiReviewReport,
    width: usize,
    theme: &Theme,
    t: &crate::i18n::UiText,
) -> Vec<Line<'static>> {
    let generated = review_report_lines(report, width, theme, t);
    let section_labels = [
        t.review.investigations_section,
        t.review.verdict_section,
        t.review.coverage_section,
        t.review.limitations_section,
        t.review.findings_section,
        t.review.observations_section,
        t.review.suggestions_section,
        t.review.candidates_section,
        t.review.report_section,
        t.review.final_message_section,
    ];
    let body_at = generated
        .iter()
        .position(|line| {
            let plain: String = line
                .spans
                .iter()
                .map(|span| span.content.as_ref())
                .collect();
            section_labels.contains(&plain.trim())
        })
        .unwrap_or(generated.len());
    let mut lines = review_page_meta_lines(report, width, theme, t);
    if body_at < generated.len() {
        lines.push(Line::default());
        lines.extend(generated.into_iter().skip(body_at));
    }
    let formal_count = report
        .findings
        .iter()
        .filter(|finding| finding.is_formal())
        .count();
    let observation_count = report
        .findings
        .iter()
        .filter(|finding| finding.is_observation())
        .count();
    let suggestion_count = report
        .findings
        .iter()
        .filter(|finding| finding.is_suggestion())
        .count();
    let candidate_count = report
        .findings
        .iter()
        .filter(|finding| {
            matches!(
                finding.disposition,
                Some(
                    leveler_client_protocol::UiReviewFindingDisposition::Candidate
                        | leveler_client_protocol::UiReviewFindingDisposition::Rejected
                        | leveler_client_protocol::UiReviewFindingDisposition::Duplicate
                )
            )
        })
        .count();
    let sections: [(&str, Option<usize>); 10] = [
        (
            t.review.investigations_section,
            Some(report.summary.investigations.len()),
        ),
        (t.review.verdict_section, None),
        (
            t.review.coverage_section,
            Some(report.verdict.coverage.len()),
        ),
        (
            t.review.limitations_section,
            Some(report.verdict.limitations.len()),
        ),
        (t.review.findings_section, Some(formal_count)),
        (t.review.observations_section, Some(observation_count)),
        (t.review.suggestions_section, Some(suggestion_count)),
        (t.review.candidates_section, Some(candidate_count)),
        (t.review.report_section, None),
        (t.review.final_message_section, None),
    ];
    for line in &mut lines {
        let plain: String = line
            .spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect();
        let plain = plain.trim();
        if let Some((label, count)) = sections.iter().find(|(label, _)| *label == plain) {
            *line = crate::render::section_header_line(label, *count, None, theme, width);
        }
    }
    lines
}

fn review_page_meta_lines(
    report: &leveler_client_protocol::UiReviewReport,
    width: usize,
    theme: &Theme,
    t: &crate::i18n::UiText,
) -> Vec<Line<'static>> {
    let summary = &report.summary;
    let mut rows = vec![
        crate::render::KeyValueRow::new(
            t.review.status,
            crate::render::transcript_lines::review_status_label(summary.status, t),
        )
        .tone(crate::render::RowTone::Accent),
        crate::render::KeyValueRow::new(
            t.review.scope,
            crate::render::transcript_lines::review_scope_label(&summary.scope, t),
        ),
        crate::render::KeyValueRow::new(t.review.focus, summary.focus.clone()),
        crate::render::KeyValueRow::new(t.review.id, summary.id.clone()),
        crate::render::KeyValueRow::new(
            t.review.time,
            format!(
                "{} → {}",
                summary.created_at,
                summary.finished_at.as_deref().unwrap_or("-")
            ),
        ),
        crate::render::KeyValueRow::new(
            t.review.findings_section,
            crate::review_result::counts_line(summary, t),
        ),
    ];
    if !summary.model.is_empty() {
        let usage = t
            .review
            .usage
            .replacen("{}", &summary.usage.input_tokens.to_string(), 1)
            .replacen("{}", &summary.usage.output_tokens.to_string(), 1)
            .replacen("{}", &summary.usage.cached_input_tokens.to_string(), 1);
        rows.push(crate::render::KeyValueRow::new(
            t.review.model,
            format!("{} · {usage}", summary.model),
        ));
    }
    if let Some(workspace) = &report.object.workspace {
        rows.push(crate::render::KeyValueRow::new(
            "workspace",
            workspace.clone(),
        ));
    }
    if let Some(head) = &report.object.head {
        let revision = report.object.revision.as_deref().unwrap_or("-");
        rows.push(crate::render::KeyValueRow::new(
            "HEAD",
            format!("{head} · {revision} · dirty={}", report.object.dirty),
        ));
    }
    rows.push(crate::render::KeyValueRow::new(
        t.review.report_section,
        t.review
            .report_revision
            .replacen("{}", &summary.report_revision.to_string(), 1)
            .replacen("{}", &summary.report_evidence_revision.to_string(), 1),
    ));
    if summary.object_changed {
        rows.push(
            crate::render::KeyValueRow::new("!", t.review.object_changed)
                .tone(crate::render::RowTone::Warning),
        );
    }
    if summary.modified_source {
        rows.push(
            crate::render::KeyValueRow::new("!", t.review.modified_source)
                .tone(crate::render::RowTone::Error),
        );
    }
    match summary.report_source {
        leveler_client_protocol::UiReviewReportSource::Submitted => {}
        leveler_client_protocol::UiReviewReportSource::None => {
            rows.push(
                crate::render::KeyValueRow::new("!", t.review.report_source_none)
                    .tone(crate::render::RowTone::Warning),
            );
        }
        leveler_client_protocol::UiReviewReportSource::Legacy => {
            rows.push(
                crate::render::KeyValueRow::new("!", t.review.report_source_legacy)
                    .tone(crate::render::RowTone::Warning),
            );
        }
    }
    if summary.report_stale {
        rows.push(
            crate::render::KeyValueRow::new("!", t.review.report_stale)
                .tone(crate::render::RowTone::Warning),
        );
    }
    if let Some(detail) = summary
        .failure
        .as_deref()
        .or(summary.stop_detail.as_deref())
        .filter(|detail| !detail.trim().is_empty())
    {
        rows.push(
            crate::render::KeyValueRow::new("!", detail.trim())
                .tone(crate::render::RowTone::Warning),
        );
    }
    let mut lines = crate::render::key_value_lines(&rows, width, theme);
    if lines.is_empty() {
        lines.push(Line::default());
    }
    lines
}

/// Build the report body from the durable review row. The same lines serve the
/// inline conversation block and the explicit report page. Findings are listed
/// before the reviewer's prose so a reader sees evidence before conclusion;
/// the prose itself is rendered as Markdown, never parsed for control flow.
fn review_report_lines(
    report: &leveler_client_protocol::UiReviewReport,
    width: usize,
    theme: &Theme,
    t: &crate::i18n::UiText,
) -> Vec<Line<'static>> {
    let mut out = Vec::new();
    let summary = &report.summary;
    let head = Style::default()
        .fg(theme.text.primary)
        .add_modifier(Modifier::BOLD);
    let muted = Style::default().fg(theme.text.secondary);
    let accent = Style::default()
        .fg(theme.accent.primary)
        .add_modifier(Modifier::BOLD);

    out.push(Line::from(vec![
        Span::styled(
            crate::render::transcript_lines::review_status_label(summary.status, t),
            accent,
        ),
        Span::styled(
            format!(
                " · {}",
                crate::render::transcript_lines::review_scope_label(&summary.scope, t)
            ),
            muted,
        ),
    ]));
    push_report_line(
        &mut out,
        &format!("{}: ", t.review.focus),
        &summary.focus,
        head,
        width,
    );
    push_report_line(
        &mut out,
        &format!("{}: ", t.review.id),
        &summary.id,
        muted,
        width,
    );
    push_report_line(
        &mut out,
        &format!("{}: ", t.review.time),
        &format!(
            "{} → {}",
            summary.created_at,
            summary.finished_at.as_deref().unwrap_or("-")
        ),
        muted,
        width,
    );
    let usage = t
        .review
        .usage
        .replacen("{}", &summary.usage.input_tokens.to_string(), 1);
    let usage = usage.replacen("{}", &summary.usage.output_tokens.to_string(), 1);
    let usage = usage.replacen("{}", &summary.usage.cached_input_tokens.to_string(), 1);
    push_report_line(
        &mut out,
        &format!("{}: ", t.review.model),
        &format!("{} · {usage}", summary.model),
        muted,
        width,
    );
    if let Some(workspace) = &report.object.workspace {
        push_report_line(&mut out, "workspace: ", workspace, muted, width);
    }
    if let Some(head) = &report.object.head {
        let revision = report.object.revision.as_deref().unwrap_or("-");
        push_report_line(
            &mut out,
            "HEAD: ",
            &format!("{head} · {revision} · dirty={}", report.object.dirty),
            muted,
            width,
        );
    }
    if summary.object_changed {
        push_report_line(&mut out, "!", t.review.object_changed, accent, width);
    }
    match summary.report_source {
        leveler_client_protocol::UiReviewReportSource::Submitted => {
            push_report_line(
                &mut out,
                "",
                &t.review
                    .report_revision
                    .replacen("{}", &summary.report_revision.to_string(), 1)
                    .replacen("{}", &summary.report_evidence_revision.to_string(), 1),
                muted,
                width,
            );
        }
        leveler_client_protocol::UiReviewReportSource::None => {
            push_report_line(&mut out, "!", t.review.report_source_none, accent, width);
        }
        leveler_client_protocol::UiReviewReportSource::Legacy => {
            push_report_line(&mut out, "!", t.review.report_source_legacy, accent, width);
        }
    }
    if summary.report_stale {
        push_report_line(&mut out, "!", t.review.report_stale, accent, width);
    }
    if !summary.investigations.is_empty() {
        out.push(Line::from(""));
        out.push(Line::from(Span::styled(
            t.review.investigations_section,
            Style::default()
                .fg(theme.text.primary)
                .add_modifier(Modifier::BOLD),
        )));
        for investigation in &summary.investigations {
            let state = match investigation.state {
                leveler_client_protocol::UiReviewInvestigationState::Running => {
                    t.review.investigation_running
                }
                leveler_client_protocol::UiReviewInvestigationState::Completed => {
                    t.review.investigation_completed
                }
                leveler_client_protocol::UiReviewInvestigationState::Incomplete => {
                    t.review.investigation_incomplete
                }
                leveler_client_protocol::UiReviewInvestigationState::Failed => {
                    t.review.investigation_failed
                }
                leveler_client_protocol::UiReviewInvestigationState::Cancelled => {
                    t.review.investigation_cancelled
                }
            };
            let mut row = format!("· {} — {state}", investigation.title);
            if investigation.findings > 0 {
                row.push_str(" · ");
                row.push_str(&t.review.investigation_findings.replacen(
                    "{}",
                    &investigation.findings.to_string(),
                    1,
                ));
            }
            push_report_line(&mut out, "  ", &row, muted, width);
            if let Some(objective) = investigation.objective.as_deref() {
                push_report_line(&mut out, "    ", objective, muted, width);
            }
        }
    }
    if let Some(detail) = summary
        .failure
        .as_deref()
        .or(summary.stop_detail.as_deref())
        .filter(|detail| !detail.trim().is_empty())
    {
        push_report_line(&mut out, "!", detail, accent, width);
    }

    // Structured verdict before the prose: conclusion, what was actually
    // covered, and what stopped the review. Empty declarations say so; they
    // never become "no issues".
    out.push(Line::from(""));
    out.push(Line::from(Span::styled(
        t.review.verdict_section.to_string(),
        head,
    )));
    push_report_line(
        &mut out,
        "",
        crate::render::transcript_lines::review_conclusion_label(report.verdict.conclusion, t),
        head,
        width,
    );
    push_report_line(&mut out, "  ", t.review.verdict_note, muted, width);
    out.push(Line::from(Span::styled(
        t.review.coverage_section.to_string(),
        head,
    )));
    if report.verdict.coverage.is_empty() {
        push_report_line(&mut out, "  ", t.review.coverage_undeclared, muted, width);
    }
    for coverage in &report.verdict.coverage {
        let status = crate::render::transcript_lines::review_coverage_label(coverage.status, t);
        let dimension = dimension_label(coverage.dimension, t);
        let mut line = format!("{dimension}: {status}");
        if let Some(scope) = coverage
            .scope
            .as_deref()
            .filter(|scope| !scope.trim().is_empty())
        {
            line.push_str(&format!(" · {}: {scope}", t.review.scope));
        }
        push_report_line(&mut out, "  ", &line, muted, width);
        if !coverage.evidence_refs.is_empty() {
            push_report_line(
                &mut out,
                "  ",
                &format!(
                    "{}: {}",
                    t.review.evidence,
                    coverage.evidence_refs.join(", ")
                ),
                muted,
                width,
            );
        }
        if let Some(limitation) = coverage
            .limitations
            .as_deref()
            .filter(|limitation| !limitation.trim().is_empty())
        {
            push_report_line(
                &mut out,
                "  ",
                &format!("{}: {limitation}", t.review.limitations_section),
                muted,
                width,
            );
        }
    }
    if !report.verdict.limitations.is_empty() {
        out.push(Line::from(Span::styled(
            t.review.limitations_section.to_string(),
            head,
        )));
        for limitation in &report.verdict.limitations {
            let source = match limitation.source {
                leveler_client_protocol::UiReviewLimitationSource::Runtime => {
                    t.review.limitation_source_runtime
                }
                leveler_client_protocol::UiReviewLimitationSource::Reviewer => {
                    t.review.limitation_source_reviewer
                }
            };
            let kind =
                crate::render::transcript_lines::review_limitation_kind_label(limitation.kind, t);
            push_report_line(
                &mut out,
                "  ",
                &format!("[{source}/{kind}] {}", limitation.detail),
                muted,
                width,
            );
        }
    }

    out.push(Line::from(""));
    out.push(Line::from(Span::styled(
        t.review.findings_section.to_string(),
        head,
    )));
    let formal: Vec<&leveler_client_protocol::UiReviewFinding> = report
        .findings
        .iter()
        .filter(|finding| finding.is_formal())
        .collect();
    let observations: Vec<&leveler_client_protocol::UiReviewFinding> = report
        .findings
        .iter()
        .filter(|finding| finding.is_observation())
        .collect();
    let suggestions: Vec<&leveler_client_protocol::UiReviewFinding> = report
        .findings
        .iter()
        .filter(|finding| finding.is_suggestion())
        .collect();
    let undecided_or_rejected: Vec<&leveler_client_protocol::UiReviewFinding> = report
        .findings
        .iter()
        .filter(|finding| {
            matches!(
                finding.disposition,
                Some(
                    leveler_client_protocol::UiReviewFindingDisposition::Candidate
                        | leveler_client_protocol::UiReviewFindingDisposition::Rejected
                        | leveler_client_protocol::UiReviewFindingDisposition::Duplicate
                )
            )
        })
        .collect();
    if formal.is_empty() {
        push_report_line(
            &mut out,
            "  ",
            if undecided_or_rejected.is_empty() && observations.is_empty() && suggestions.is_empty()
            {
                t.review.no_findings_detail
            } else {
                t.review.no_formal_findings
            },
            muted,
            width,
        );
    } else {
        push_report_line(
            &mut out,
            "  ",
            t.review.findings_identity_note,
            muted,
            width,
        );
    }
    for finding in &formal {
        let mut label = String::new();
        if let Some(severity) = finding.severity {
            label.push_str(&severity_label(severity));
        }
        if let Some(dimension) = finding.dimension {
            label.push_str(&format!(" [{}]", dimension_label(dimension, t)));
        }
        if let Some(confidence) = finding.confidence {
            label.push_str(&format!(" [{}]", confidence_label(confidence)));
        }
        if finding.disposition == Some(leveler_client_protocol::UiReviewFindingDisposition::Adopted)
        {
            label.push_str(&format!(" [{}]", t.review.disposition_adopted));
        }
        let title = if label.is_empty() {
            format!("{} · {}", finding.id, finding.title)
        } else {
            format!("{} · {label} {}", finding.id, finding.title)
        };
        push_report_line(&mut out, "", &title, head, width);
        let mut location = finding.file.clone().unwrap_or_default();
        if let (Some(file), Some(line)) = (&finding.file, finding.line) {
            location = format!("{file}:{line}");
        }
        if !location.is_empty() {
            push_report_line(&mut out, "  ", &location, muted, width);
        }
        if !finding.source_child.is_empty() {
            // The durable source is the child identity. Present the
            // investigation's title when this report carries it; a raw UUID
            // is attribution without a reader.
            let source = report
                .summary
                .investigations
                .iter()
                .find(|investigation| investigation.id == finding.source_child)
                .map(|investigation| investigation.title.as_str())
                .unwrap_or(finding.source_child.as_str());
            push_report_line(
                &mut out,
                "  ",
                &t.review.finding_source.replacen("{}", source, 1),
                muted,
                width,
            );
        }
        if finding.summary != finding.title {
            push_report_line(&mut out, "  ", &finding.summary, muted, width);
        }
        for (label, value) in [
            (t.review.evidence, finding.evidence.as_deref()),
            (t.review.impact, finding.impact.as_deref()),
            (t.review.recommendation, finding.recommendation.as_deref()),
        ] {
            if let Some(value) = value.filter(|value| !value.trim().is_empty()) {
                push_report_line(&mut out, "  ", &format!("{label}: {value}"), muted, width);
            }
        }
        push_report_line(
            &mut out,
            "  ",
            if finding.reproduced {
                t.review.reproduced
            } else {
                t.review.not_reproduced
            },
            muted,
            width,
        );
    }

    // Non-formal observations and optional suggestions are rendered in their
    // own sections: they are useful evidence, never formal defects or severity
    // counts.
    for (section, notes) in [
        (t.review.observations_section, &observations),
        (t.review.suggestions_section, &suggestions),
    ] {
        if notes.is_empty() {
            continue;
        }
        out.push(Line::from(""));
        out.push(Line::from(Span::styled(section.to_string(), head)));
        for finding in notes {
            let mut location = finding.file.clone().unwrap_or_default();
            if let (Some(file), Some(line)) = (&finding.file, finding.line) {
                location = format!("{file}:{line}");
            }
            let title = if location.is_empty() {
                format!("{} · {}", finding.id, finding.title)
            } else {
                format!("{} · {} ({location})", finding.id, finding.title)
            };
            push_report_line(&mut out, "", &title, muted, width);
            if finding.summary != finding.title {
                push_report_line(&mut out, "  ", &finding.summary, muted, width);
            }
            for (label, value) in [
                (t.review.evidence, finding.evidence.as_deref()),
                (t.review.recommendation, finding.recommendation.as_deref()),
            ] {
                if let Some(value) = value.filter(|value| !value.trim().is_empty()) {
                    push_report_line(&mut out, "  ", &format!("{label}: {value}"), muted, width);
                }
            }
        }
    }

    // Investigator candidates and the Lead's decisions stay visible without
    // masquerading as formal defects. A rejected or merged candidate is
    // evidence history, not a finding count.
    if !undecided_or_rejected.is_empty() {
        out.push(Line::from(""));
        out.push(Line::from(Span::styled(
            t.review.candidates_section.to_string(),
            head,
        )));
        for finding in &undecided_or_rejected {
            let disposition = match finding.disposition {
                Some(leveler_client_protocol::UiReviewFindingDisposition::Candidate) => {
                    t.review.disposition_candidate.to_string()
                }
                Some(leveler_client_protocol::UiReviewFindingDisposition::Adopted) => {
                    t.review.disposition_adopted.to_string()
                }
                Some(leveler_client_protocol::UiReviewFindingDisposition::Rejected) => {
                    t.review.disposition_rejected.to_string()
                }
                Some(leveler_client_protocol::UiReviewFindingDisposition::Duplicate) => t
                    .review
                    .disposition_duplicate
                    .replacen("{}", finding.duplicate_of.as_deref().unwrap_or("-"), 1),
                None => String::new(),
            };
            let source = if finding.source_child.is_empty() {
                String::new()
            } else {
                let source = report
                    .summary
                    .investigations
                    .iter()
                    .find(|investigation| investigation.id == finding.source_child)
                    .map(|investigation| investigation.title.as_str())
                    .unwrap_or(finding.source_child.as_str());
                format!(" · {}", t.review.finding_source.replacen("{}", source, 1))
            };
            push_report_line(
                &mut out,
                "",
                &format!("[{disposition}] {} ({}){source}", finding.title, finding.id),
                muted,
                width,
            );
            if let Some(reason) = finding
                .disposition_reason
                .as_deref()
                .filter(|reason| !reason.trim().is_empty())
            {
                push_report_line(
                    &mut out,
                    "  ",
                    &t.review.disposition_reason.replacen("{}", reason, 1),
                    muted,
                    width,
                );
            }
        }
    }

    out.push(Line::from(""));
    out.push(Line::from(Span::styled(
        t.review.report_section.to_string(),
        head,
    )));
    if report.report.trim().is_empty() {
        push_report_line(&mut out, "  ", "—", muted, width);
        if !report.final_message.trim().is_empty() {
            out.push(Line::from(""));
            out.push(Line::from(Span::styled(
                t.review.final_message_section.to_string(),
                head,
            )));
            out.extend(crate::markdown::MdDoc::parse(&report.final_message).to_lines(width, theme));
        }
    } else {
        out.extend(crate::markdown::MdDoc::parse(&report.report).to_lines(width, theme));
    }
    out
}

fn push_report_line(
    out: &mut Vec<Line<'static>>,
    prefix: &str,
    text: &str,
    style: Style,
    width: usize,
) {
    let indent = " ".repeat(UnicodeWidthStr::width(prefix));
    let inner_width = width.saturating_sub(UnicodeWidthStr::width(prefix)).max(1);
    let rows = crate::render::text::wrap(text, inner_width);
    if rows.is_empty() {
        out.push(Line::from(prefix.to_string()));
        return;
    }
    for (index, row) in rows.into_iter().enumerate() {
        let lead = if index == 0 {
            prefix.to_string()
        } else {
            indent.clone()
        };
        out.push(Line::from(vec![
            Span::styled(lead, style),
            Span::styled(row, style),
        ]));
    }
}

pub(crate) fn severity_label(severity: leveler_client_protocol::UiReviewSeverity) -> String {
    use leveler_client_protocol::UiReviewSeverity;
    match severity {
        UiReviewSeverity::P0 => "P0",
        UiReviewSeverity::P1 => "P1",
        UiReviewSeverity::P2 => "P2",
        UiReviewSeverity::P3 => "P3",
    }
    .to_string()
}

pub(crate) fn confidence_label(confidence: leveler_client_protocol::UiReviewConfidence) -> String {
    use leveler_client_protocol::UiReviewConfidence;
    match confidence {
        UiReviewConfidence::High => "high",
        UiReviewConfidence::Medium => "medium",
        UiReviewConfidence::Low => "low",
    }
    .to_string()
}

pub(crate) fn dimension_label(
    dimension: leveler_client_protocol::UiReviewDimension,
    t: &crate::i18n::UiText,
) -> &'static str {
    use leveler_client_protocol::UiReviewDimension;
    match dimension {
        UiReviewDimension::Code => t.review.dimension_code,
        UiReviewDimension::Business => t.review.dimension_business,
        UiReviewDimension::Security => t.review.dimension_security,
        UiReviewDimension::Architecture => t.review.dimension_architecture,
        UiReviewDimension::Test => t.review.dimension_test,
        UiReviewDimension::Delivery => t.review.dimension_delivery,
        UiReviewDimension::Session => t.review.dimension_session,
    }
}

fn render_plan_screen(frame: &mut Frame, area: Rect, state: &mut AppState) {
    let t = state.t();
    let page = crate::secondary::SecondaryPage {
        title: t.active_plan,
        status: crate::secondary::main_status_spans(state, area.width as usize),
        hint: t.plan_detail_hint,
    };
    let layout = crate::secondary::page_layout(state, area, 0);
    crate::secondary::draw_header(frame, state, &layout, &page);
    crate::secondary::draw_footer(frame, state, &layout, &page);
    let theme = &state.theme;
    let body = layout.content;
    if body.width == 0 || body.height == 0 {
        return;
    }
    let plan = crate::workbench::plan_detail_plan(state);
    let live = state.plan_detail_item.is_none() && state.is_busy();
    let lines = plan_detail_lines(plan, body.width as usize, theme, t, live);
    render_scrolled(frame, body, state, lines);
}

fn plan_detail_lines(
    plan: Option<&leveler_client_protocol::UiPlan>,
    width: usize,
    theme: &Theme,
    t: &crate::i18n::UiText,
    live: bool,
) -> Vec<Line<'static>> {
    let Some(plan) = plan else {
        return vec![Line::from(Span::styled(
            t.plan_detail_empty.to_string(),
            Style::default().fg(theme.text.muted),
        ))];
    };
    if plan.steps.is_empty() {
        return vec![Line::from(Span::styled(
            t.plan_detail_empty.to_string(),
            Style::default().fg(theme.text.muted),
        ))];
    }
    let (done, total) = crate::workbench::plan_done_total(plan);
    let progress = if live || plan.state == leveler_client_protocol::UiPlanState::Completed {
        t.plan_n_done
            .replace("{done}", &done.to_string())
            .replace("{total}", &total.to_string())
    } else {
        t.plan_last_recorded
            .replace("{done}", &done.to_string())
            .replace("{total}", &total.to_string())
    };
    let mut lines = vec![crate::render::section_header_line(
        &format!("{} · {progress}", t.active_plan),
        None,
        None,
        theme,
        width,
    )];
    lines.push(Line::default());
    lines.extend(plan_steps_lines(plan, width, theme, t));
    if let Some(history) = crate::workbench::plan_history_label(plan, t) {
        lines.push(Line::from(Span::styled(
            history,
            Style::default().fg(theme.text.muted),
        )));
    }
    lines
}

/// The plan's ordered steps with their typed status, shared by the Plan page
/// and the Goal detail's plan projection. Every step is painted; a long
/// description wraps under its prefix instead of being truncated.
fn plan_steps_lines(
    plan: &leveler_client_protocol::UiPlan,
    width: usize,
    theme: &Theme,
    t: &crate::i18n::UiText,
) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    for step in &plan.steps {
        let prefix = format!(
            "{} {}. ",
            crate::plan_cell::plan_glyph(step.status),
            step.index + 1
        );
        let prefix_width = UnicodeWidthStr::width(prefix.as_str());
        let text_width = width.saturating_sub(prefix_width).max(1);
        let wrapped = wrap(&step.description, text_width);
        let glyph_style = match step.status {
            leveler_client_protocol::PlanStepStatus::Running => {
                Style::default().fg(theme.accent.primary)
            }
            leveler_client_protocol::PlanStepStatus::Done => {
                Style::default().fg(theme.status.success)
            }
            leveler_client_protocol::PlanStepStatus::Failed => {
                Style::default().fg(theme.status.error)
            }
            leveler_client_protocol::PlanStepStatus::Pending => {
                Style::default().fg(theme.text.secondary)
            }
            leveler_client_protocol::PlanStepStatus::Skipped
            | leveler_client_protocol::PlanStepStatus::Abandoned => {
                Style::default().fg(theme.text.muted)
            }
        };
        let text_style = match step.status {
            leveler_client_protocol::PlanStepStatus::Running => Style::default()
                .fg(theme.text.primary)
                .add_modifier(Modifier::BOLD),
            leveler_client_protocol::PlanStepStatus::Failed => {
                Style::default().fg(theme.text.primary)
            }
            _ => Style::default().fg(theme.text.secondary),
        };
        let mut painted = 0;
        for (index, row) in wrapped.into_iter().enumerate() {
            if index == 0 {
                lines.push(Line::from(vec![
                    Span::styled(prefix.clone(), glyph_style),
                    Span::styled(row, text_style),
                ]));
            } else {
                lines.push(Line::from(vec![
                    Span::raw(" ".repeat(prefix_width)),
                    Span::styled(row, text_style),
                ]));
            }
            painted += 1;
        }
        if painted == 0 {
            lines.push(Line::from(Span::styled(prefix, glyph_style)));
        }
        if step.status == leveler_client_protocol::PlanStepStatus::Running {
            lines.push(Line::from(Span::styled(
                format!("{}{}", " ".repeat(prefix_width), t.plan_detail_current),
                Style::default().fg(theme.text.muted),
            )));
        }
    }
    lines
}

pub(crate) fn pad_to_width(s: &str, width: usize) -> String {
    let w = unicode_width::UnicodeWidthStr::width(s);
    if w >= width {
        s.to_string()
    } else {
        format!("{s}{}", " ".repeat(width - w))
    }
}

#[cfg(test)]
mod tests {
    use super::panes::pad_line_to_width;
    use super::text::sanitize_terminal_line;
    use super::{
        assistant_split, item_render, render, render_list_focused, render_scrolled,
        tool_action_label, tool_summary, truncate_display,
    };
    use crate::screen::Screen;
    use crate::state::{AppState, Boot};
    use crate::theme::Theme;
    use crate::transcript::{
        AssistantBlock, RecapBlock, ToolCallBlock, ToolGroupBlock, ToolStatus, TranscriptItem,
    };
    use leveler_client_protocol::{MessageId, SessionId, ToolCallId};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::layout::Rect;
    use ratatui::text::Line;
    use unicode_width::UnicodeWidthStr;

    #[test]
    fn truncate_display_measures_by_width_not_char_count() {
        // 5 CJK chars = 10 cells. A budget of 6 must not return all 5 chars.
        let out = truncate_display("你好世界啊", 6);
        assert!(UnicodeWidthStr::width(out.as_str()) <= 6, "got {out:?}");
        assert!(out.ends_with('…'));
        // Fits exactly (no ellipsis).
        assert_eq!(truncate_display("abc", 3), "abc");
        assert_eq!(truncate_display("你好", 4), "你好");
    }

    #[test]
    fn partial_pane_rendering_clears_stale_line_tails() {
        let mut terminal = Terminal::new(TestBackend::new(24, 4)).unwrap();
        let state = test_state();
        let area = Rect::new(0, 0, 24, 2);

        terminal
            .draw(|frame| {
                render_scrolled(
                    frame,
                    area,
                    &state,
                    vec![Line::from("very very long stale tail")],
                )
            })
            .unwrap();
        terminal
            .draw(|frame| render_scrolled(frame, area, &state, vec![Line::from("short")]))
            .unwrap();

        let first = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .take(24)
            .map(|cell| cell.symbol())
            .collect::<String>();
        assert!(
            !first.contains("stale") && !first.contains("tail"),
            "scrolled pane left stale text: {first:?}"
        );
        assert!(first.trim_end().ends_with("short"), "short row: {first:?}");

        terminal
            .draw(|frame| {
                render_list_focused(
                    frame,
                    area,
                    vec![Line::from("selected row with stale tail")],
                    0,
                    &Theme::dark(),
                )
            })
            .unwrap();
        terminal
            .draw(|frame| {
                render_list_focused(frame, area, vec![Line::from("row")], 0, &Theme::dark())
            })
            .unwrap();
        let first = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .take(24)
            .map(|cell| cell.symbol())
            .collect::<String>();
        assert!(
            !first.contains("stale") && !first.contains("tail"),
            "focused list left stale text: {first:?}"
        );
        assert!(first.trim_end().ends_with("row"), "row: {first:?}");
    }

    #[test]
    fn scrolled_pane_clears_rows_that_scroll_off() {
        // Reproduces the Diff residual: longer lines leave right-hand fragments
        // of identifiers when a later frame paints shorter content into the
        // same rows (file switch / scroll past dense patch hunks).
        let mut terminal = Terminal::new(TestBackend::new(20, 3)).unwrap();
        let mut state = test_state();
        let area = Rect::new(0, 0, 20, 3);
        let dense = vec![
            Line::from("+AuthModule,Middleware"),
            Line::from("+OrgModule,WsModule,"),
            Line::from("+ProjectModule,Roles"),
        ];
        terminal
            .draw(|frame| render_scrolled(frame, area, &state, dense))
            .unwrap();

        // Simulate switching to a file whose patch is just the footer.
        let short = vec![Line::from("help")];
        state.screen_scroll = 0;
        terminal
            .draw(|frame| render_scrolled(frame, area, &state, short))
            .unwrap();
        let view: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        for ghost in ["Auth", "Module", "Middleware", "Org", "Project", "Roles"] {
            assert!(
                !view.contains(ghost),
                "file switch left residual {ghost:?} in {view:?}"
            );
        }
        assert!(view.contains("help"), "expected help in view: {view:?}");

        // Scroll a tall list so early rows leave the viewport entirely.
        let tall: Vec<Line<'static>> = (0..10)
            .map(|i| Line::from(format!("+ModuleName{i:02},tailXXXX")))
            .chain(std::iter::once(Line::from("help")))
            .collect();
        state.screen_scroll = 0;
        terminal
            .draw(|frame| render_scrolled(frame, area, &state, tall.clone()))
            .unwrap();
        state.screen_scroll = 100; // clamp to end
        terminal
            .draw(|frame| render_scrolled(frame, area, &state, tall))
            .unwrap();
        let view: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        assert!(
            !view.contains("ModuleName00") && !view.contains("tailXXXX"),
            "scroll-to-end left early residual: {view:?}"
        );
        assert!(view.contains("help"), "footer should be visible: {view:?}");
    }

    #[test]
    fn sanitize_terminal_line_expands_tabs_and_strips_controls() {
        let out = sanitize_terminal_line("a\tb\r\x1bc");
        assert!(!out.contains('\t'), "tab must expand: {out:?}");
        assert!(!out.contains('\r'), "cr must not reach Print: {out:?}");
        assert!(!out.contains('\u{1b}'), "esc must not reach Print: {out:?}");
        // "a" + 7 spaces to col 8 + "b" + space (for \r) + space (for esc) + "c"
        assert!(out.starts_with("a       b"), "tabstop-8 expand: {out:?}");
        assert_eq!(out, "a       b  c");
    }

    #[test]
    fn pad_line_to_width_fills_and_truncates() {
        let padded = pad_line_to_width(Line::from("hi"), 5);
        let w: usize = padded
            .spans
            .iter()
            .map(|s| UnicodeWidthStr::width(s.content.as_ref()))
            .sum();
        assert_eq!(w, 5);
        let truncated = pad_line_to_width(Line::from("hello world"), 5);
        let tw: usize = truncated
            .spans
            .iter()
            .map(|s| UnicodeWidthStr::width(s.content.as_ref()))
            .sum();
        assert_eq!(tw, 5);
    }

    // Replays the run-loop's progressive commit over cumulative streaming
    // snapshots (each a growing prefix; the last is the finished message) and
    // returns the lines committed to scrollback across all frames.
    fn simulate_stream(snapshots: &[&str]) -> Vec<String> {
        let theme = Theme::no_color();
        let width = 40;
        let mut committed: Vec<super::Line<'static>> = Vec::new();
        let mut assistant_lines = 0usize;
        for (i, text) in snapshots.iter().enumerate() {
            let done = i == snapshots.len() - 1;
            let block = AssistantBlock {
                id: MessageId::new("m1"),
                text: text.to_string(),
                done,
                rendered: done.then(|| crate::markdown::MdDoc::parse(text)),
                kind: crate::transcript::AssistantKind::Final,
                reply_phase: Default::default(),
            };
            let (full, stable) = assistant_split(&block, &theme, width);
            let upto = if done { full.len() } else { stable };
            if upto > assistant_lines {
                committed.extend(full[assistant_lines..upto].iter().cloned());
                assistant_lines = upto;
            }
        }
        committed.iter().map(line_text).collect()
    }

    fn line_text(line: &super::Line<'static>) -> String {
        line.spans.iter().map(|s| s.content.as_ref()).collect()
    }

    #[test]
    fn progressive_commit_reproduces_full_message_exactly() {
        let theme = Theme::no_color();
        // A message that streams in over several frames, block by block.
        let final_text = "# Overview\n\nfirst point here\n\nsecond point here\n\nthird and last";
        let snapshots = [
            "# Over",
            "# Overview\n\nfirst point",
            "# Overview\n\nfirst point here\n\nsecond point here",
            "# Overview\n\nfirst point here\n\nsecond point here\n\nthird and last",
        ];
        let committed = simulate_stream(&snapshots);

        // The full, finished render (what a one-shot commit would produce).
        let done = AssistantBlock {
            id: MessageId::new("m1"),
            text: final_text.to_string(),
            done: true,
            rendered: Some(crate::markdown::MdDoc::parse(final_text)),
            kind: crate::transcript::AssistantKind::Final,
            reply_phase: Default::default(),
        };
        let full: Vec<String> = assistant_split(&done, &theme, 40)
            .0
            .iter()
            .map(line_text)
            .collect();

        // Progressive commit must equal the whole message exactly: no duplicated
        // lines, no gaps, correct order.
        assert_eq!(committed, full);
    }

    #[test]
    fn progressive_commit_never_freezes_a_partial_markdown_table() {
        let theme = Theme::no_color();
        let final_text = "| 阶段 | 工时 |\n|------|------|\n| 基础设施（model + store + DynamicReader） | 1 天 |\n| Admin 后端 API（repo/service/handler/路由） | 0.5 天 |\n| Admin 前端页面（API 封装 + 表格 + 编辑弹窗） | 0.5 天 |\n| 消费者改造 + 联调 + 测试 | 0.5 天 |";
        let mut snapshots: Vec<&str> = final_text
            .char_indices()
            .skip(1)
            .map(|(index, _)| &final_text[..index])
            .collect();
        snapshots.push(final_text);

        let committed = simulate_stream(&snapshots);
        let done = AssistantBlock {
            id: MessageId::new("m1"),
            text: final_text.to_string(),
            done: true,
            rendered: Some(crate::markdown::MdDoc::parse(final_text)),
            kind: crate::transcript::AssistantKind::Final,
            reply_phase: Default::default(),
        };
        let full: Vec<String> = assistant_split(&done, &theme, 40)
            .0
            .iter()
            .map(line_text)
            .collect();

        assert_eq!(committed, full);
    }

    #[test]
    fn progressive_commit_does_not_freeze_raw_strong_markers() {
        let theme = Theme::no_color();
        let final_text = "## 一句话总结\n\n> **CodeLeveler 是一个用 Rust 写的跨平台编程 Agent，能够理解代码并执行任务。**";
        let snapshots = [
            "## 一句话总结",
            "## 一句话总结\n\n> **CodeLeveler 是一个用 Rust 写的跨平台编程 Agent",
            final_text,
        ];
        let committed = simulate_stream(&snapshots);
        let done = AssistantBlock {
            id: MessageId::new("m1"),
            text: final_text.to_string(),
            done: true,
            rendered: Some(crate::markdown::MdDoc::parse(final_text)),
            kind: crate::transcript::AssistantKind::Final,
            reply_phase: Default::default(),
        };
        let full: Vec<String> = assistant_split(&done, &theme, 40)
            .0
            .iter()
            .map(line_text)
            .collect();

        assert_eq!(committed, full);
        assert!(
            committed.iter().all(|line| !line.contains("**")),
            "raw strong markers leaked into scrollback: {committed:?}"
        );
    }

    #[test]
    fn run_command_shows_the_command() {
        let s = tool_summary(
            "run_command",
            r#"{"program":"cargo","args":["check","-p","example-core"]}"#,
        );
        assert_eq!(s, "cargo check -p example-core");
    }

    #[test]
    fn run_command_hides_duplicate_program_arg() {
        let s = tool_summary(
            "run_command",
            r#"{"program":"pytest","args":["pytest","tests/providers/test_retry_classification.py","-q"]}"#,
        );
        assert_eq!(s, "pytest tests/providers/test_retry_classification.py -q");
    }

    #[test]
    fn read_shows_path_and_range() {
        let s = tool_summary(
            "read",
            r#"{"path":"src/lib.rs","start_line":1,"end_line":100}"#,
        );
        assert_eq!(s, "src/lib.rs:1-100");
    }

    #[test]
    fn grep_shows_pattern_and_path() {
        // `tool_summary` is the Chinese-pinned form, so the joining word is
        // Chinese too — it used to be a hardcoded English " in " in both.
        let s = tool_summary("grep", r#"{"pattern":"TODO","path":"crates"}"#);
        assert_eq!(s, "\"TODO\" 于 crates");
        let en = crate::tool_cell::tool_summary_for(
            "grep",
            r#"{"pattern":"TODO","path":"crates"}"#,
            crate::i18n::Locale::En.text(),
        );
        assert_eq!(en, "\"TODO\" in crates");
    }

    #[test]
    fn apply_patch_shows_touched_files() {
        let s = tool_summary(
            "apply_patch",
            r#"{"patch":"*** Begin Patch\n*** Update File: src/a.rs\n*** End Patch"}"#,
        );
        assert_eq!(s, "src/a.rs");
        // A new file (the screenshot case): show the added path, not raw JSON.
        let s = tool_summary(
            "apply_patch",
            &serde_json::json!({
                "patch": "*** Begin Patch\n*** Add File: crates/api/src/sse/chat.rs\n+//! SSE parsing\n*** End Patch"
            })
            .to_string(),
        );
        assert_eq!(s, "crates/api/src/sse/chat.rs");

        // Some providers stream tool arguments with raw newlines inside a JSON
        // string. That is not valid JSON, but the one-line tool heading should
        // still show the touched file instead of a giant {"patch":... blob.
        let s = tool_summary(
            "apply_patch",
            "{\"patch\":\"*** Begin Patch\n*** Update File: src/cli.ts\n*** End Patch\"}",
        );
        assert_eq!(s, "src/cli.ts");
    }

    #[test]
    fn update_plan_shows_explanation_not_raw_json() {
        let s = tool_summary(
            "update_plan",
            r#"{"explanation":"WireApi 枚举已更新，现在创建 Chat SSE 解析器","plan":[{"step":"x","status":"pending"}]}"#,
        );
        assert!(
            s.contains("WireApi") && !s.contains('{'),
            "explanation, not raw JSON: {s}"
        );
        assert_eq!(tool_action_label("update_plan"), "更新计划");
    }

    #[test]
    fn update_goal_shows_human_resolution_not_raw_json() {
        let s = tool_summary(
            "update_goal",
            r#"{"status":"complete","summary":"完成了对示例 CLI 项目的安装验证"}"#,
        );
        assert_eq!(s, "完成：完成了对示例 CLI 项目的安装验证");
        assert_eq!(tool_action_label("update_goal"), "目标收尾");
        assert_eq!(tool_action_label("request_user_input"), "询问");
        assert_eq!(tool_action_label("ask_user"), "询问");
    }

    #[test]
    fn unknown_or_non_json_falls_back() {
        assert_eq!(tool_summary("run_command", "cargo test"), "cargo test");
    }

    #[test]
    fn shell_command_summary_is_human_readable() {
        let s = tool_summary(
            "shell_command",
            r#"{"cmd":"cd /tmp && cargo test --workspace"}"#,
        );
        assert_eq!(s, "cargo test --workspace");
        assert!(!s.contains("cmd"), "{s}");
        assert!(!s.contains('{'), "{s}");
    }

    fn test_state() -> crate::state::AppState {
        crate::state::AppState::new(
            Theme::no_color(),
            crate::state::Boot {
                session_id: leveler_client_protocol::SessionId::new("s1"),
                user: "u".into(),
                version: "0".into(),
                show_welcome: false,
                draft_path: None,
                history_path: None,
                context_window: 0,
                locale: crate::i18n::Locale::Zh,
                untrusted_config: Vec::new(),
                model_notice: None,
                thinking: None,
            },
        )
    }

    /// Rows inside the hosted card, excluding the border. A full-frame read
    /// also contains the workbench, and that chrome has its own `│`.
    fn card_rows(state: &mut AppState, w: u16, h: u16) -> Vec<String> {
        let backend = TestBackend::new(w, h);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|frame| render(frame, state)).unwrap();
        let buf = terminal.backend().buffer();
        let geom = crate::workspace::frame_geom(
            ratatui::layout::Rect {
                x: 0,
                y: 0,
                width: w,
                height: h,
            },
            state.active_screen,
        );
        let x0 = geom.popup.x.saturating_add(1);
        let x1 = geom
            .popup
            .x
            .saturating_add(geom.popup.width)
            .saturating_sub(1);
        let mut rows = Vec::new();
        for y in geom.popup.y..geom.popup.y.saturating_add(geom.popup.height) {
            let mut line = String::new();
            let mut x = x0;
            while x < x1.min(buf.area.width) {
                let sym = buf.cell((x, y)).map(|c| c.symbol()).unwrap_or(" ");
                let width = sym.width().max(1) as u16;
                if x.saturating_add(width) > x1 {
                    break;
                }
                line.push_str(sym);
                x += width;
            }
            rows.push(line.trim_end().to_string());
        }
        rows
    }

    fn render_text(state: &mut AppState, w: u16, h: u16) -> String {
        let backend = TestBackend::new(w, h);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|frame| render(frame, state)).unwrap();
        let buf = terminal.backend().buffer();
        let mut out = String::new();
        for y in 0..buf.area.height {
            let mut x = 0;
            while x < buf.area.width {
                let sym = buf.cell((x, y)).map(|c| c.symbol()).unwrap_or(" ");
                out.push_str(sym);
                x += sym.width().max(1) as u16;
            }
            out.push('\n');
        }
        out
    }

    /// Text between the modal's side borders. A page assertion reads that
    /// column, not the dimmed conversation beside the popup.
    fn modal_body(line: &str) -> &str {
        let Some(start) = line.find('│') else {
            return line;
        };
        let rest = &line[start + '│'.len_utf8()..];
        let end = rest.rfind('│').unwrap_or(rest.len());
        &rest[..end]
    }

    fn nav_column(line: &str) -> Option<usize> {
        let byte = line.find('←')?;
        Some(unicode_width::UnicodeWidthStr::width(&line[..byte]))
    }

    fn nav_column_for(width: u16, height: u16) -> usize {
        let geom = crate::workspace::frame_geom(
            ratatui::layout::Rect {
                x: 0,
                y: 0,
                width,
                height,
            },
            Screen::Activity,
        );
        if geom.title_row.height > 0 {
            // A border title starts after `┌─ `.
            geom.popup.x as usize + 3
        } else {
            // Borderless pages draw their own full-page shell, whose margin is
            // the Secondary padding, not the hosted card gutter.
            geom.content.x as usize + crate::secondary::padding_x(geom.content.width) as usize
        }
    }

    /// A hosted page answers every keystroke itself — Esc backs out, j/k
    /// scroll — so the card must not paint a composer. The dimmed workbench
    /// outside the card may still show the draft; keys do not reach it.
    #[test]
    fn a_full_screen_view_does_not_draw_an_input_it_will_not_accept() {
        for screen in [
            Screen::Tools,
            Screen::Diff,
            Screen::Help,
            Screen::Sessions,
            Screen::ForeignSessions,
            Screen::Activity,
        ] {
            let mut state = test_state();
            state.composer.replace("DRAFTMARKER");
            state.active_screen = screen;
            let text = render_text(&mut state, 80, 30);
            let inside = text
                .lines()
                .filter(|line| line.contains('│') || line.contains('┌') || line.contains('└'))
                .any(|line| modal_body(line).contains("DRAFTMARKER"));
            assert!(
                !inside,
                "{screen:?} draws a composer inside the card:\n{text}"
            );
        }
    }

    /// The Diff page is the same surface as an inline edit: the selected
    /// file's patch gets the shared bands, and the file list still names it.
    #[test]
    fn the_diff_page_paints_the_shared_bands() {
        use leveler_client_protocol::{UiDiff, UiDiffFile};
        let mut state = test_state();
        state.theme = Theme::dark();
        state.diff = Some(UiDiff {
            files: vec![UiDiffFile {
                path: "src/a.rs".into(),
                added: 1,
                removed: 1,
                patch: Some(
                    "--- a/src/a.rs\n+++ b/src/a.rs\n@@ -1,2 +1,2 @@\n fn main() {}\n-old_name();\n+new_name();\n"
                        .into(),
                ),
            }],
        });
        state.diff_selected = 0;
        state.active_screen = Screen::Diff;
        let backend = TestBackend::new(100, 30);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|frame| render(frame, &mut state)).unwrap();
        let buf = terminal.backend().buffer();
        let mut found = false;
        for y in 0..buf.area.height {
            let (text, columns) = row_columns(buf, y);
            if let Some(byte) = text.find("new_name") {
                found = true;
                let col = column_at(&columns, byte);
                let bg = buf.cell((col, y)).map(|c| c.bg);
                assert_eq!(
                    bg,
                    Some(Theme::dark().diff.added_inline_bg),
                    "the changed token keeps the shared inline band: {text:?} col {col}"
                );
            }
            if let Some(byte) = text.find("+ new_name") {
                let col = column_at(&columns, byte);
                assert_eq!(
                    buf.cell((col, y)).map(|c| c.bg),
                    Some(Theme::dark().diff.added_bg),
                    "the row band reaches the marker: {text:?} col {col}"
                );
            }
        }
        assert!(found, "the add row is painted on the Diff page");
    }

    /// Display columns of one buffer row. A wide glyph occupies two cells;
    /// concatenating every cell's symbol and then measuring it lands past
    /// the glyph whenever the conversation beside the card is CJK.
    fn row_columns(buf: &ratatui::buffer::Buffer, y: u16) -> (String, Vec<(usize, u16)>) {
        let mut text = String::new();
        let mut columns = Vec::new();
        let mut x = 0u16;
        while x < buf.area.width {
            let sym = buf.cell((x, y)).map(|c| c.symbol()).unwrap_or(" ");
            let width = sym.width().max(1) as u16;
            columns.push((text.len(), x));
            text.push_str(sym);
            x += width;
        }
        (text, columns)
    }

    fn column_at(columns: &[(usize, u16)], byte: usize) -> u16 {
        columns
            .iter()
            .rev()
            .find(|(start, _)| *start <= byte)
            .map(|(_, col)| *col)
            .unwrap_or(0)
    }

    /// An empty output section is still a section: the muted state sits at the
    /// section body indent, not drifting on the page's left edge.
    #[test]
    fn background_detail_empty_output_is_an_indented_section_state() {
        let mut state = test_state();
        state.background_task_labels.insert(
            "bg-empty".into(),
            crate::state::BackgroundTaskChrome::running("make up", 0),
        );
        state.activity_open = Some(crate::activity::ActivityId::Background("bg-empty".into()));
        state.active_screen = Screen::Activity;
        let rows = card_rows(&mut state, 90, 24);
        let section = rows
            .iter()
            .find(|line| line.contains('输') && line.contains('出') && !line.contains("暂无"))
            .unwrap_or_else(|| panic!("section present:\n{rows:?}"));
        let gutter = section.find("输出").expect("section title");
        let empty = rows
            .iter()
            .find(|line| line.contains("暂无输出"))
            .expect("empty state");
        assert_eq!(
            empty.find("暂无输出"),
            Some(gutter + crate::layout::DETAIL_BODY_INDENT.len()),
            "empty state is indented under its section:\n{rows:?}"
        );
    }

    /// A background Activity Detail shows the real command, its retained
    /// output, and the viewport's follow state — the same surface the child
    /// detail uses, not a second background-specific screen.
    #[test]
    fn background_page_keeps_identity_visible_at_log_tail() {
        let mut state = test_state();
        let mut chrome = crate::state::BackgroundTaskChrome::running(
            "unique-task-command-with-a-very-long-full-command-to-wrap-over-many-terminal-columns",
            0,
        );
        chrome.output = (0..80).map(|n| format!("[stdout] log-{n}\n")).collect();
        chrome.pid = Some(12345);
        state
            .background_task_labels
            .insert("bg-tail".into(), chrome);
        crate::activity::open_background_list(&mut state);
        for (w, h) in [(80, 24), (40, 12)] {
            let text = render_text(&mut state, w, h);
            assert!(text.contains("unique-task"), "{text}");
            assert!(text.contains("12345"), "fixed facts missing: {text}");
            let header_y = state.background_output_rect.unwrap().y.saturating_sub(2) as usize;
            let header = text.lines().nth(header_y).unwrap();
            assert!(header.contains("运行中"), "fixed status missing: {header}");
            assert!(
                header.contains(state.t().background_stop_button),
                "stop missing: {header}"
            );
            assert!(text.contains("log-79"), "tail missing: {text}");
            assert!(
                !text
                    .lines()
                    .any(|line| line.contains("log-")
                        && line.contains(state.t().background_stop_button)),
                "stop overlays log: {text}"
            );
        }
        render_text(&mut state, 10, 3);
    }

    #[test]
    fn background_page_resize_does_not_create_unread_output() {
        let mut state = test_state();
        let mut chrome = crate::state::BackgroundTaskChrome::running("cmd", 0);
        chrome.output = (0..50)
            .map(|n| format!("[stdout] line-{n}-{}\n", "内容".repeat(30)))
            .collect();
        state
            .background_task_labels
            .insert("bg-resize".into(), chrome);
        crate::activity::open_background_list(&mut state);
        render_text(&mut state, 80, 24);
        crate::activity::scroll_selected_output(&mut state, -8);
        let old_scroll = crate::activity::background_task_view(&state, "bg-resize").scroll;
        render_text(&mut state, 40, 12);
        assert_eq!(
            crate::activity::background_task_view(&state, "bg-resize").unread,
            0
        );
        crate::reducer::reduce(
            &mut state,
            crate::action::Action::Runtime(
                leveler_client_protocol::RuntimeEvent::BackgroundTaskOutput {
                    task_id: "bg-resize".into(),
                    chunk: "[stderr] fresh-line\n".into(),
                },
            ),
        );
        render_text(&mut state, 40, 12);
        let view = crate::activity::background_task_view(&state, "bg-resize");
        assert_eq!(view.unread, 1);
        assert_eq!(view.scroll, old_scroll);
        assert!(!view.follow);
        crate::activity::bottom_selected_output(&mut state);
        let text = render_text(&mut state, 40, 12);
        assert!(text.contains("fresh-line"), "{text}");
        assert_eq!(
            crate::activity::background_task_view(&state, "bg-resize").unread,
            0
        );
    }

    #[test]
    fn background_page_full_command_and_unicode_output_are_reachable() {
        let mut state = test_state();
        let command = "printf 甲乙丙丁戊己庚辛壬癸 --long-command-tail";
        let mut chrome = crate::state::BackgroundTaskChrome::running(command, 0);
        chrome.output = "[stderr] 甲乙丙丁戊己庚辛壬癸ABCDEFGHIJ-output-tail".into();
        state
            .background_task_labels
            .insert("bg-long".into(), chrome);
        let summary = crate::activity::background_job_list(&state)
            .rows()
            .next()
            .unwrap()
            .clone();
        let rows = super::background_detail_pane_lines(
            &state,
            &summary,
            "bg-long",
            20,
            &state.theme,
            state.t(),
        );
        let joined = rows
            .iter()
            .map(|row| {
                row.spans
                    .iter()
                    .map(|s| s.content.as_ref())
                    .collect::<String>()
                    .trim_start()
                    .to_string()
            })
            .collect::<String>();
        assert!(
            joined.contains("--long-command-tail"),
            "command cut: {joined}"
        );
        assert!(
            joined.contains("ABCDEFGHIJ-output-tail"),
            "output cut: {joined}"
        );
        assert!(rows.iter().all(|row| row.width() <= 20), "row overflow");
    }

    #[test]
    fn background_detail_shows_command_output_and_follow_state() {
        let mut state = test_state();
        state.background_task_labels.insert(
            "bg-1".into(),
            crate::state::BackgroundTaskChrome {
                label: "cargo test --workspace".into(),
                started_elapsed_secs: 0,
                ok: None,
                stopped: false,
                exit_code: None,
                duration_ms: None,
                pid: None,
                last_output_at: None,
                output: "Compiling leveler-core ...\ntest result: ok\n".into(),
                unknown: false,
                lost: false,
                conflict: false,
                started_known: true,
                ready: None,
            },
        );
        state.activity_open = Some(crate::activity::ActivityId::Background("bg-1".into()));
        state.active_screen = Screen::Activity;
        let text = render_text(&mut state, 90, 30);
        assert!(text.contains("Background Task"), "{text}");
        assert!(text.contains("$ cargo test --workspace"), "{text}");
        assert!(text.contains("Compiling leveler-core"), "{text}");
        assert!(text.contains("Follow ON"), "{text}");

        // Scrolling back pauses follow and says so; the content stays put.
        crate::activity::scroll_lines(&mut state, -1);
        let text = render_text(&mut state, 90, 30);
        assert!(text.contains("Follow PAUSED"), "{text}");
        assert!(!text.contains("Follow ON"), "{text}");
    }

    /// A terminal background task keeps its detail: the row is not deletable
    /// just because the process exited, and the page switches to the terminal
    /// status instead of closing.
    #[test]
    fn a_finished_background_detail_stays_readable() {
        let mut state = test_state();
        state.background_task_labels.insert(
            "bg-1".into(),
            crate::state::BackgroundTaskChrome {
                label: "cargo test --workspace".into(),
                started_elapsed_secs: 0,
                ok: Some(true),
                stopped: false,
                exit_code: Some(0),
                duration_ms: Some(133_000),
                pid: None,
                last_output_at: None,
                output: "test result: ok. 428 passed\n".into(),
                unknown: false,
                lost: false,
                conflict: false,
                started_known: true,
                ready: None,
            },
        );
        state.activity_open = Some(crate::activity::ActivityId::Background("bg-1".into()));
        state.active_screen = Screen::Activity;
        let text = render_text(&mut state, 90, 30);
        assert!(text.contains("Background Task"), "{text}");
        assert!(text.contains("test result: ok"), "{text}");
        assert!(text.contains("exit 0"), "{text}");
        assert!(
            !text.contains("x 停止"),
            "a terminal task has nothing left to stop:\n{text}"
        );
    }

    /// A running child with a known activity log: six reads, nine commands and
    /// a live `grep`. Builds the read model directly so the page can be asserted
    /// without a runtime.
    fn running_child_with_activity() -> AppState {
        use crate::multi_agent::ChildUpdate;
        let mut state = test_state();
        state.status = leveler_client_protocol::RuntimeStatus::Busy;
        state.team.apply_update(ChildUpdate {
            id: "c1".into(),
            nickname: "Euclid".into(),
            role: "explorer".into(),
            done: false,
            ok: false,
            detail: "调查 portal-web 的选择器归属".into(),
            title: Some("调查选择器归属".into()),
            profile_id: None,
            agent_name: None,
            read_only: true,
            contribution: None,
            stop: None,
            limit: None,
            started_elapsed_secs: 0,
        });
        for _ in 0..6 {
            state.team.apply_activity(
                "c1",
                "tool_started",
                "read",
                r#"{"path":"public-order.css"}"#,
                false,
            );
            state
                .team
                .apply_activity("c1", "tool_finished", "read", "ok", false);
        }
        for _ in 0..9 {
            state.team.apply_activity(
                "c1",
                "tool_started",
                "run_command",
                r#"{"program":"rg","args":["selector","."]}"#,
                false,
            );
            state
                .team
                .apply_activity("c1", "tool_finished", "run_command", "match", false);
        }
        state.team.apply_activity(
            "c1",
            "tool_started",
            "grep",
            r#"{"pattern":"public-order","path":"web"}"#,
            false,
        );
        state.activity_open = Some(crate::activity::ActivityId::Child("c1".into()));
        state.active_screen = Screen::Activity;
        state
    }

    /// A Detail Page is not a bare renderer: the navigation owns the edge, the
    /// page body sits on the shared content gutter, and a section's body is one
    /// level deeper. The spacing comes from the shared tokens, so both detail
    /// pages line up at the same columns.
    #[test]
    fn detail_pages_share_one_content_gutter() {
        let mut state = test_state();
        state.background_task_labels.insert(
            "bg-1".into(),
            crate::state::BackgroundTaskChrome {
                label: "cargo test --workspace".into(),
                started_elapsed_secs: 0,
                ok: None,
                stopped: false,
                exit_code: None,
                duration_ms: None,
                pid: None,
                last_output_at: None,
                output: "Compiling leveler-tui\n".into(),
                unknown: false,
                lost: false,
                conflict: false,
                started_known: true,
                ready: None,
            },
        );
        state.activity_open = Some(crate::activity::ActivityId::Background("bg-1".into()));
        state.active_screen = Screen::Activity;
        let text = render_text(&mut state, 90, 30);
        let lines: Vec<&str> = text.lines().collect();
        let header = lines
            .iter()
            .copied()
            .find(|l| l.contains("Background Task"))
            .expect("identity header");
        // A bordered card names the page and paints `[×]`. The title, the
        // rule and the body share one gutter; a section body is one indent
        // deeper. There is no `←` on this row.
        let body = modal_body(header);
        assert!(body.contains("[×]"), "close on the title row: {header}");
        assert!(!body.contains("←"), "no second back glyph: {header}");
        let byte = header.find("Background Task").expect("title");
        assert_eq!(
            unicode_width::UnicodeWidthStr::width(&header[..byte]),
            nav_column_for(90, 30),
            "title shares the card title gutter: {header:?}"
        );
        let geom = crate::workspace::frame_geom(
            ratatui::layout::Rect {
                x: 0,
                y: 0,
                width: 90,
                height: 30,
            },
            Screen::Activity,
        );
        let x0 = geom.popup.x.saturating_add(1) as usize;
        let content_col = geom.content.x as usize
            + crate::secondary::card_gutter(geom.content.width) as usize
            - x0;
        let rows = card_rows(&mut state, 90, 30);
        for (needle, indent) in [
            ("cargo test --workspace", 0),
            ("命令", 0),
            ("$ cargo test --workspace", 2),
            ("输出", 0),
            ("Compiling leveler-tui", 2),
        ] {
            let line = rows
                .iter()
                .find(|l| l.contains(needle) && !l.contains('×'))
                .unwrap_or_else(|| panic!("missing {needle:?} in:\n{rows:?}"));
            assert_eq!(
                line.find(needle),
                Some(content_col + indent),
                "{needle:?} off the gutter in {line:?}"
            );
        }
    }

    /// The Sub-agent page is not a tool trace. Repeated calls fold into one
    /// semantic line, the live call is the only expanded one, and no raw tool
    /// name leaks.
    #[test]
    fn sub_agent_detail_folds_tool_runs_and_never_shows_raw_tool_names() {
        let mut state = running_child_with_activity();
        let text = render_text(&mut state, 90, 40);
        assert!(text.contains("读取 6 次"), "{text}");
        assert!(text.contains("执行了 9 个命令"), "{text}");
        assert!(
            !text.contains("run_command"),
            "raw tool name leaked:\n{text}"
        );
        assert!(!text.contains("read"), "raw tool name leaked:\n{text}");
        // The live call is expanded: its action and its target are both shown.
        assert!(text.contains("● 搜索代码"), "{text}");
        assert!(text.contains("public-order"), "{text}");
        // No row may claim two contradictory states at once.
        for line in text.lines() {
            assert!(
                !(line.contains('●') && line.contains('✓')),
                "conflicting status glyphs: {line:?}"
            );
        }
    }

    /// The footer is the same language on every Detail Page: a running task can
    /// be stopped, a settled one cannot, and `Esc 返回` is always present.
    #[test]
    fn detail_footer_says_stop_only_while_stoppable() {
        let mut running = running_child_with_activity();
        let run_text = render_text(&mut running, 90, 30);
        assert!(run_text.contains("Esc 返回"), "{run_text}");
        assert!(run_text.contains("x 停止"), "{run_text}");

        let mut settled = running_child_with_activity();
        settled.team.apply_update(crate::multi_agent::ChildUpdate {
            id: "c1".into(),
            nickname: "Euclid".into(),
            role: "explorer".into(),
            done: true,
            ok: true,
            detail: "调查完成".into(),
            title: None,
            profile_id: None,
            agent_name: None,
            read_only: true,
            contribution: None,
            stop: None,
            limit: None,
            started_elapsed_secs: 0,
        });
        let settled_text = render_text(&mut settled, 90, 30);
        assert!(settled_text.contains("Esc 返回"), "{settled_text}");
        assert!(
            !settled_text.contains("x 停止"),
            "a settled child has nothing to stop:\n{settled_text}"
        );
    }

    /// Every Detail Page survives a terminal too narrow for its own columns.
    #[test]
    fn detail_pages_do_not_panic_on_a_narrow_terminal() {
        for (w, h) in [(12u16, 5u16), (20, 6), (30, 5), (40, 24)] {
            let mut bg = test_state();
            bg.background_task_labels.insert(
                "bg-1".into(),
                crate::state::BackgroundTaskChrome {
                    label: "a-very-long-command --with a-very-long-argument".into(),
                    started_elapsed_secs: 0,
                    ok: None,
                    stopped: false,
                    exit_code: None,
                    duration_ms: None,
                    pid: None,
                    last_output_at: None,
                    output: "a line of output that is much wider than the terminal\n".into(),
                    unknown: false,
                    lost: false,
                    conflict: false,
                    started_known: true,
                    ready: None,
                },
            );
            bg.activity_open = Some(crate::activity::ActivityId::Background("bg-1".into()));
            bg.active_screen = Screen::Activity;
            let _ = render_text(&mut bg, w, h);

            let mut child = running_child_with_activity();
            let _ = render_text(&mut child, w, h);
        }
    }

    /// Resizing the terminal re-lays out every frame; the page must keep its
    /// identity, gutter and footer at each size and leave no ghost of the
    /// previous geometry.
    #[test]
    fn detail_page_relayouts_cleanly_across_resizes() {
        let mut state = running_child_with_activity();
        for (w, h) in [(100u16, 40u16), (40, 12), (80, 24), (30, 8)] {
            let text = render_text(&mut state, w, h);
            // A short frame has no card chrome, so the page's own `←` is the
            // gutter. A card names the page at that same gutter and puts `[×]`
            // on the row.
            let borderless = h < 12;
            if borderless {
                let nav = text.lines().find(|line| line.contains('←')).unwrap_or("");
                assert_eq!(
                    nav_column(nav),
                    Some(nav_column_for(w, h)),
                    "w={w}: nav off the content gutter:\n{text}"
                );
            } else {
                let line = text
                    .lines()
                    .find(|line| line.contains("Sub-agent"))
                    .unwrap_or("");
                let byte = line.find("Sub-agent").unwrap_or(0);
                let col = unicode_width::UnicodeWidthStr::width(&line[..byte]);
                assert_eq!(
                    col,
                    nav_column_for(w, h),
                    "w={w}: title off the content gutter:\n{text}"
                );
                assert!(text.contains("[×]"), "w={w}: no close:\n{text}");
            }
            assert!(
                text.contains("Sub-agent"),
                "w={w}: page identity survives resize:\n{text}"
            );
            assert!(
                text.contains("Esc 返回") && text.contains("x 停止"),
                "w={w}: footer stays fixed:\n{text}"
            );
            for line in text.lines() {
                assert!(
                    line.chars().count() as u16 <= w,
                    "w={w}: a row overran the terminal: {line:?}"
                );
            }
        }
    }

    /// A child that was stopped and a child that finished are not the same
    /// thing, and the detail page is where a reader goes to find out which.
    /// It said only "失败", while the runtime had typed the reason — the same
    /// reason `stop_label` prints everywhere else.
    #[test]
    fn a_stopped_child_detail_says_how_it_was_stopped() {
        let mut state = stopped_child_state();
        let text = render_text(&mut state, 90, 30);
        assert!(
            text.contains("预算耗尽"),
            "the detail must name the stop the runtime typed:\n{text}"
        );
    }

    /// A child the wall clock stopped is not a child that "failed on its
    /// budget". The runtime typed the bound; the surface must say it: the
    /// detail reads unfinished, and the reason is the timeout, not the
    /// generic budget word that also covers a spent token budget.
    #[test]
    fn a_wall_clock_timeout_detail_reads_as_unfinished_timeout() {
        let mut state =
            stopped_child_state_hit(Some(leveler_client_protocol::ChildLimit::Duration));
        let text = render_text(&mut state, 90, 30);
        let meta = text
            .lines()
            .find(|l| l.contains("超时"))
            .unwrap_or_else(|| panic!("the detail must name the wall-clock bound:\n{text}"));
        assert!(
            meta.contains("未完成") && !meta.contains("失败"),
            "a stopped child did not fail; it did not finish: {meta:?}"
        );
        assert!(
            !meta.contains("预算耗尽"),
            "the duration bound must not read as a spent budget: {meta:?}"
        );
    }

    /// The distinction is the typed limit, not the wording: a token-budget
    /// stop keeps the budget label.
    #[test]
    fn a_token_budget_stop_keeps_the_budget_word() {
        let mut state =
            stopped_child_state_hit(Some(leveler_client_protocol::ChildLimit::ModelTokens));
        let text = render_text(&mut state, 90, 30);
        assert!(text.contains("预算耗尽"), "{text}");
        assert!(!text.contains("超时"), "{text}");
    }

    /// Cross-feature: the two concurrent closures meet on one row. A child that
    /// timed out keeps the semantic task title from its spawn — not the full
    /// purpose — and its detail reads the wall-clock bound, not a generic
    /// budget word. Neither feature may overwrite the other's fact.
    #[test]
    fn a_timed_out_child_keeps_its_task_title_and_reads_as_timeout() {
        use crate::multi_agent::ChildUpdate;
        let mut state = test_state();
        let update = |done: bool, stop, limit| ChildUpdate {
            id: "c1".into(),
            nickname: "Euclid".into(),
            role: "explorer".into(),
            done,
            ok: false,
            detail: "你在 CodeLeveler 仓库里做一次只读调查，解释 Windows CI 的两个 flaky tests。"
                .into(),
            title: Some("调查 Windows CI 两个 flaky tests".into()),
            profile_id: None,
            agent_name: None,
            read_only: true,
            contribution: None,
            stop,
            limit,
            started_elapsed_secs: 0,
        };
        state.team.apply_update(update(false, None, None));
        state.team.apply_update(update(
            true,
            Some(leveler_client_protocol::ChildStop::Budget),
            Some(leveler_client_protocol::ChildLimit::Duration),
        ));

        let summary = crate::activity::summaries(&state)
            .into_iter()
            .find(|s| s.id == crate::activity::ActivityId::Child("c1".into()))
            .expect("the child row");
        assert_eq!(
            summary.task_title.as_deref(),
            Some("调查 Windows CI 两个 flaky tests"),
            "the semantic title must survive the terminal and must not fall back to the purpose"
        );

        state.activity_open = Some(crate::activity::ActivityId::Child("c1".into()));
        state.active_screen = Screen::Activity;
        let text = render_text(&mut state, 90, 30);
        assert!(text.contains("未完成") && text.contains("超时"), "{text}");
        assert!(!text.contains("预算耗尽"), "{text}");
    }

    /// Same rule `collaboration_glyph` already enforces one panel over: a call
    /// that ran is not an outcome that succeeded. Every step of an aborted
    /// child carried a success check, so a reviewer that was cut off mid-way
    /// read as one that finished every step it started.
    #[test]
    fn the_steps_of_a_stopped_child_are_not_marked_done() {
        let mut state = stopped_child_state();
        let text = render_text(&mut state, 90, 30);
        // The activity rows carry a status glyph and a user-language label.
        let row = |needle: &str| {
            text.lines()
                .map(modal_body)
                .filter(|l| l.contains(needle))
                .find(|l| {
                    let g = l.trim_start().chars().next();
                    matches!(g, Some('✓') | Some('●') | Some('·'))
                })
                .unwrap_or_else(|| panic!("the fixture must list {needle} as a step:\n{text}"))
                .to_string()
        };
        // It was on `grep` when it was stopped: that step never finished, so
        // it must not wear a check.
        assert!(
            !row("搜索").contains('✓'),
            "the step it died on is not a completed one: {:?}",
            row("搜索")
        );
        // It had already moved past `read`, so that one did finish —
        // marking it unknown would lose true information.
        assert!(
            row("读取").contains('✓'),
            "a step the child moved past did finish: {:?}",
            row("读取")
        );
    }

    fn stopped_child_state() -> AppState {
        stopped_child_state_hit(None)
    }

    fn stopped_child_state_hit(limit: Option<leveler_client_protocol::ChildLimit>) -> AppState {
        use crate::multi_agent::ChildUpdate;
        let mut state = test_state();
        let update = |done: bool, stop| ChildUpdate {
            id: "c1".into(),
            nickname: "Euclid".into(),
            role: "code-reviewer".into(),
            done,
            ok: false,
            detail: "审查持久化改动".into(),
            title: None,
            profile_id: None,
            agent_name: None,
            read_only: true,
            contribution: None,
            stop,
            limit,
            started_elapsed_secs: 0,
        };
        state.team.apply_update(update(false, None));
        state
            .team
            .apply_activity("c1", "tool_started", "read", "{}", false);
        state
            .team
            .apply_activity("c1", "tool_started", "grep", "{}", false);
        state.team.apply_update(update(
            true,
            Some(leveler_client_protocol::ChildStop::Budget),
        ));
        state.activity_open = Some(crate::activity::ActivityId::Child("c1".into()));
        state.active_screen = Screen::Activity;
        state
    }

    #[test]
    fn help_first_page_shows_goal_command() {
        let mut state = AppState::new(
            Theme::no_color(),
            Boot {
                session_id: SessionId::new("s1"),
                user: "u".into(),
                version: "0".into(),
                show_welcome: false,
                draft_path: None,
                history_path: None,
                context_window: 0,
                locale: crate::i18n::Locale::Zh,
                untrusted_config: Vec::new(),
                model_notice: None,
                thinking: None,
            },
        );
        state.active_screen = Screen::Help;

        let text = render_text(&mut state, 80, 24);
        assert!(
            text.contains("/goal"),
            "help first page should advertise /goal:\n{text}"
        );
    }

    fn line_str(line: &super::Line<'static>) -> String {
        line.spans.iter().map(|s| s.content.as_ref()).collect()
    }

    #[test]
    fn busy_status_shows_real_activity_when_known() {
        let mut s = test_state();
        s.status = leveler_client_protocol::RuntimeStatus::Busy;
        s.activity = Some("运行 cargo test".into());
        let text = line_str(&crate::status_line::status_lines(&s, 80)[0]);
        assert!(
            text.contains("运行 cargo test"),
            "the real activity must be shown, not a whimsy word: {text:?}"
        );
    }

    #[test]
    fn list_scroll_offset_keeps_focus_visible() {
        use super::panes::list_scroll_offset;
        // Focus within the first page: no scroll.
        assert_eq!(list_scroll_offset(20, 10, 0), 0);
        assert_eq!(list_scroll_offset(20, 10, 9), 0);
        // Focus past the fold: scroll just enough to keep it on the last row.
        assert_eq!(list_scroll_offset(20, 10, 10), 1);
        assert_eq!(list_scroll_offset(20, 10, 15), 6);
        // Never scroll past the end (max = 20 - 10 = 10).
        assert_eq!(list_scroll_offset(20, 10, 19), 10);
        // Content shorter than the pane: never scroll.
        assert_eq!(list_scroll_offset(5, 10, 4), 0);
    }

    #[test]
    fn sub_agent_block_without_role_has_no_empty_brackets() {
        use crate::transcript::SubAgentBlock;
        let item = TranscriptItem::SubAgent(SubAgentBlock {
            agent_name: None,
            expanded: false,
            id: "a1".into(),
            nickname: "Newton".into(),
            role: String::new(),
            status: ToolStatus::Ok,
            task: String::new(),
            title: None,
            detail: "done".into(),
            progress: Default::default(),
            recent_step: None,
            started_elapsed_secs: 0,
            settled_elapsed_secs: Some(0),
            contribution: crate::multi_agent::Contribution::Pending,
            stop: None,
            limit: None,
            interrupted: false,
            unreported: false,
        });
        let text: String = item_render(
            &item,
            &Theme::no_color(),
            60,
            false,
            crate::i18n::Locale::Zh.text(),
        )
        .iter()
        .flat_map(|l| l.spans.iter().map(|s| s.content.to_string()))
        .collect();
        assert!(
            !text.contains("[]"),
            "empty role must not render as []: {text:?}"
        );
        assert!(text.contains("Newton"));
    }

    #[test]
    fn explorer_failure_is_named_and_explained_for_the_user() {
        use crate::transcript::SubAgentBlock;
        let item = TranscriptItem::SubAgent(SubAgentBlock {
            agent_name: None,
            expanded: false,
            id: "agent-1".into(),
            nickname: "Euclid".into(),
            role: "explorer".into(),
            status: ToolStatus::Failed,
            task: "Explore model providers".into(),
            title: None,
            detail:
                "Reached the 6-round limit before finishing.\n\nLatest note: inspecting providers"
                    .into(),
            progress: Default::default(),
            recent_step: None,
            started_elapsed_secs: 0,
            settled_elapsed_secs: Some(0),
            contribution: crate::multi_agent::Contribution::Pending,
            stop: None,
            limit: None,
            interrupted: false,
            unreported: false,
        });
        let text: String = item_render(
            &item,
            &Theme::no_color(),
            80,
            false,
            crate::i18n::Locale::Zh.text(),
        )
        .iter()
        .map(|line| line.to_string())
        .collect::<Vec<_>>()
        .join("\n");

        assert!(text.contains("探索 Agent 1 · 未完成"), "{text}");
        assert!(text.contains("未在 6 轮内完成"), "{text}");
        assert!(text.contains("最后进展：inspecting providers"), "{text}");
        assert!(!text.contains("Euclid"), "{text}");
        assert!(!text.contains("[explorer]"), "{text}");
        assert!(!text.contains("Reached the"), "{text}");
    }

    #[test]
    fn running_explorer_has_a_clear_execution_label() {
        use crate::transcript::SubAgentBlock;
        let item = TranscriptItem::SubAgent(SubAgentBlock {
            agent_name: None,
            expanded: false,
            id: "agent-1".into(),
            nickname: "Euclid".into(),
            role: "explorer".into(),
            status: ToolStatus::Running,
            task: "你是只读探查。目标仓库：/tmp/repo。这段是给 agent 的提示词。".into(),
            title: Some("Explore model provider architecture".into()),
            detail: "你是只读探查。目标仓库：/tmp/repo。这段是给 agent 的提示词。".into(),
            progress: crate::transcript::SubAgentProgress {
                active: true,
                ..Default::default()
            },
            recent_step: None,
            started_elapsed_secs: 0,
            settled_elapsed_secs: None,
            contribution: crate::multi_agent::Contribution::Pending,
            stop: None,
            limit: None,
            interrupted: false,
            unreported: false,
        });
        let text = item_render(
            &item,
            &Theme::no_color(),
            80,
            false,
            crate::i18n::Locale::Zh.text(),
        )
        .iter()
        .map(|line| line.to_string())
        .collect::<Vec<_>>()
        .join("\n");

        assert!(text.contains("探索 Agent 1 · 执行中"), "{text}");
        assert!(
            text.contains("Explore model provider architecture"),
            "{text}"
        );
        assert!(
            !text.contains("你是只读探查") && !text.contains("目标仓库"),
            "the agent prompt is not conversation text: {text}"
        );
        assert!(!text.contains("Euclid"), "{text}");
    }

    fn spawn_call_then(state: &mut crate::state::AppState, ok: bool, preview: &str) {
        use crate::action::Action;
        use crate::reducer::reduce;
        use leveler_client_protocol::{AnswerEffect, RuntimeEvent, ToolCallId};
        reduce(
            state,
            Action::Runtime(RuntimeEvent::ToolCallStarted {
                id: ToolCallId::new("s1"),
                name: "spawn_agent".into(),
                arguments: serde_json::json!({"task": "SPAWNED survey", "role": "explorer"})
                    .to_string(),
                parallel: false,
                model_step: None,
                answer_effect: Some(AnswerEffect::Bookkeeping),
            }),
        );
        if ok {
            reduce(
                state,
                Action::Runtime(RuntimeEvent::SubAgentUpdated {
                    id: "agent-1".into(),
                    nickname: "Euclid".into(),
                    role: "explorer".into(),
                    title: None,
                    done: false,
                    ok: false,
                    detail: "SPAWNED survey".into(),
                    profile_id: None,
                    profile_role: None,
                    read_only: true,
                    agent: None,
                    contribution: None,
                    outcome: None,
                    stop: None,
                    limit: None,
                    background: Some(true),
                    scope: Vec::new(),
                }),
            );
        }
        reduce(
            state,
            Action::Runtime(RuntimeEvent::ToolCallCompleted {
                exit_code: None,
                stop: None,
                id: ToolCallId::new("s1"),
                ok,
                preview: preview.into(),
                duration_ms: 3,
                applied_diff: None,
            }),
        );
    }

    fn child_event(
        id: &str,
        done: bool,
        ok: bool,
        stop: Option<leveler_client_protocol::ChildStop>,
    ) -> leveler_client_protocol::RuntimeEvent {
        leveler_client_protocol::RuntimeEvent::SubAgentUpdated {
            id: id.into(),
            nickname: "Euclid".into(),
            role: "explorer".into(),
            title: None,
            done,
            ok,
            detail: if done {
                "result".into()
            } else {
                "survey".into()
            },
            profile_id: None,
            profile_role: None,
            read_only: true,
            agent: None,
            contribution: None,
            outcome: None,
            stop,
            limit: None,
            background: Some(true),
            scope: Vec::new(),
        }
    }

    /// U4: how a child ended is read off its typed terminal, not guessed from
    /// its summary text and not collapsed into one "incomplete".
    #[test]
    fn a_child_terminal_reads_its_typed_stop() {
        use crate::action::Action;
        use crate::reducer::reduce;
        use leveler_client_protocol::ChildStop;
        for (stop, expected) in [
            (ChildStop::Cancelled, "已取消"),
            (ChildStop::Lost, "已丢失"),
            (ChildStop::Budget, "预算耗尽"),
        ] {
            let mut state = test_state();
            state.status = leveler_client_protocol::RuntimeStatus::Busy;
            reduce(
                &mut state,
                Action::Runtime(child_event("agent-1", false, false, None)),
            );
            reduce(
                &mut state,
                Action::Runtime(child_event("agent-1", true, false, Some(stop))),
            );
            let text = render_text(&mut state, 100, 30);
            assert!(text.contains(expected), "{stop:?}: {text}");
        }
    }

    /// U4 + MA3 review L3: a turn that ends with a child still drawn as
    /// running does not rewrite it to failed or interrupted — the UI holds
    /// neither fact. It says what it knows: no terminal reached this view.
    #[test]
    fn a_child_left_running_at_turn_end_reads_unreported_not_failed() {
        use crate::action::Action;
        use crate::reducer::reduce;
        use leveler_client_protocol::RuntimeEvent;
        let mut state = test_state();
        state.status = leveler_client_protocol::RuntimeStatus::Busy;
        reduce(
            &mut state,
            Action::Runtime(child_event("agent-1", false, false, None)),
        );
        reduce(
            &mut state,
            Action::Runtime(RuntimeEvent::TurnFailed {
                error: "boom".into(),
                failure: None,
                recovery: None,
            }),
        );
        let text = render_text(&mut state, 100, 30);
        assert!(text.contains("未收到结束状态"), "{text}");
        assert!(
            !text.contains("未完成") && !text.contains("已中断"),
            "{text}"
        );
        assert_eq!(
            state.team.children[0].status,
            crate::multi_agent::ChildStatus::Unreported,
            "the team says the same as the transcript"
        );
    }

    /// The runtime's own lifecycle move reaches the child: interrupted, then
    /// running again under the same id.
    #[test]
    fn a_child_state_change_moves_the_child() {
        use crate::action::Action;
        use crate::reducer::reduce;
        use leveler_client_protocol::{RuntimeEvent, UiChildState};
        let mut state = test_state();
        state.status = leveler_client_protocol::RuntimeStatus::Busy;
        reduce(
            &mut state,
            Action::Runtime(child_event("agent-1", false, false, None)),
        );
        reduce(
            &mut state,
            Action::Runtime(RuntimeEvent::SubAgentStateChanged {
                id: "agent-1".into(),
                state: UiChildState::Interrupted,
            }),
        );
        assert!(render_text(&mut state, 100, 30).contains("已中断"));
        assert_eq!(
            state.team.children[0].status,
            crate::multi_agent::ChildStatus::Interrupted
        );
        reduce(
            &mut state,
            Action::Runtime(RuntimeEvent::SubAgentStateChanged {
                id: "agent-1".into(),
                state: UiChildState::Running,
            }),
        );
        assert!(!render_text(&mut state, 100, 30).contains("已中断"));
        assert_eq!(
            state.team.children[0].status,
            crate::multi_agent::ChildStatus::Waiting
        );
    }

    /// U1: an accepted spawn is ONE entry — the child block. The spawn call's
    /// own tool cell said the same thing a second time.
    #[test]
    fn an_accepted_spawn_is_one_entry_not_a_tool_cell_and_a_child() {
        let mut state = test_state();
        state.status = leveler_client_protocol::RuntimeStatus::Busy;
        spawn_call_then(
            &mut state,
            true,
            "[sub-agent Euclid (agent-1, role=explorer)] started in the background.",
        );
        let text = render_text(&mut state, 100, 30);
        assert!(text.contains("探索 Agent 1"), "{text}");
        assert!(
            !text.contains("子 Agent ·"),
            "the spawn call rendered as its own cell: {text}"
        );
    }

    /// A refused spawn has no child block, so its failure stays visible.
    #[test]
    fn a_refused_spawn_still_shows_its_failure() {
        let mut state = test_state();
        state.status = leveler_client_protocol::RuntimeStatus::Busy;
        spawn_call_then(&mut state, false, "Unknown role `explorr`.");
        let collapsed = render_text(&mut state, 100, 30);
        assert!(
            collapsed.contains("完成 1 项操作")
                && !collapsed.contains("个失败")
                && !collapsed.contains('✗'),
            "the summary states the operation count, not the tool failure: {collapsed}"
        );
        let group = state.transcript.last_tool_group_index().unwrap();
        crate::conversation::interaction::toggle_fold(&mut state, group);
        let text = render_text(&mut state, 100, 30);
        assert!(
            text.contains("委托失败"),
            "a spawn that produced no child is a failed delegation: {text}"
        );
        assert!(
            text.contains('✗'),
            "the no-colour detail row marks the failure: {text}"
        );
    }

    #[test]
    fn multiple_sub_agents_show_distinct_work_state_purpose_and_usage() {
        use crate::action::Action;
        use crate::reducer::reduce;
        use leveler_client_protocol::RuntimeEvent;

        let mut state = test_state();
        for (id, nickname, task) in [
            ("agent-1", "Euclid", "检查 provider 架构"),
            ("agent-2", "Newton", "检查协议适配层"),
        ] {
            reduce(
                &mut state,
                Action::Runtime(RuntimeEvent::SubAgentUpdated {
                    id: id.into(),
                    nickname: nickname.into(),
                    role: "explorer".into(),
                    title: None,
                    done: false,
                    ok: false,
                    detail: task.into(),
                    profile_id: None,
                    profile_role: None,
                    read_only: false,
                    agent: None,
                    contribution: None,
                    outcome: None,
                    stop: None,
                    limit: None,
                    background: None,
                    scope: Vec::new(),
                }),
            );
        }

        // Conversation keeps one durable aggregate plus the delegated tasks;
        // the bottom runtime panel owns live identities and state.
        let waiting = render_text(&mut state, 100, 28);
        assert!(waiting.contains("2 个 agents 正在运行"), "{waiting}");
        // The brief a child was given is not conversation: the aggregate names
        // the team, and the panel below owns the live identities.
        assert!(
            !waiting.contains("检查 provider 架构") && !waiting.contains("检查协议适配层"),
            "a child's brief must not be printed: {waiting}"
        );
        assert!(
            waiting.contains("Euclid"),
            "live identity stays in the bottom panel: {waiting}"
        );

        for (id, input, output, cached) in
            [("agent-1", 1_200, 80, 600), ("agent-2", 2_400, 160, 1_200)]
        {
            reduce(
                &mut state,
                Action::Runtime(RuntimeEvent::SubAgentProgress {
                    id: id.into(),
                    active: true,
                    input_tokens: input,
                    output_tokens: output,
                    cached_input_tokens: cached,
                }),
            );
        }

        let active = render_text(&mut state, 100, 28);
        assert!(active.contains("↑3.6k ↓240"), "{active}");
        assert_eq!(
            active.matches("↑3.6k ↓240").count(),
            2,
            "durable conversation summary plus live bottom summary: {active}"
        );
    }

    #[test]
    fn english_locale_covers_recap_and_unsupported_delegation() {
        let recap = TranscriptItem::Recap(RecapBlock {
            summary: Some("Implemented".into()),
            next_step: Some("Run the app".into()),
        });
        let recap = item_render(
            &recap,
            &Theme::no_color(),
            80,
            false,
            crate::i18n::Locale::En.text(),
        )
        .iter()
        .map(|line| line.to_string())
        .collect::<Vec<_>>()
        .join("\n");
        assert!(recap.contains("recap:"), "{recap}");

        let task = TranscriptItem::ToolGroup(ToolGroupBlock {
            calls: vec![ToolCallBlock {
                timing: None,
                exit_code: None,
                output: String::new(),
                output_truncated: false,
                expanded: false,
                stop: Default::default(),
                id: ToolCallId::new("task-1"),
                name: "task".into(),
                arguments: r#"{"description":"Inspect provider architecture"}"#.into(),
                status: ToolStatus::Failed,
                preview: Some("tool error: unknown tool `task`; use `spawn_agent`".into()),
                duration_ms: None,
                parallel: false,
                batch: None,
                started_elapsed_secs: 0,
                applied_diff: None,
                images: None,
                supersedes_refusal: false,
                plan_created: None,
                plan_steps: None,
            }],
            open: false,
            display: crate::fold::DisplayMode::Collapsed,
            round: None,
        });
        let task = item_render(
            &task,
            &Theme::no_color(),
            100,
            false,
            crate::i18n::Locale::En.text(),
        )
        .iter()
        .map(|line| line.to_string())
        .collect::<Vec<_>>()
        .join("\n");
        assert!(task.contains("Delegation (unsupported)"), "{task}");
        assert!(
            task.contains("task is unsupported; use spawn_agent"),
            "{task}"
        );
        assert!(
            !task
                .chars()
                .any(|ch| ('\u{4e00}'..='\u{9fff}').contains(&ch)),
            "{task}"
        );
    }

    #[test]
    fn truncate_display_neutralizes_control_chars() {
        // A raw \r/\t/\n in tool output must not survive into a one-line summary.
        let out = truncate_display("a\r\tb\nc", 20);
        assert!(!out.contains('\r') && !out.contains('\t') && !out.contains('\n'));
        assert_eq!(out, "a  b c");
    }

    #[test]
    fn error_status_does_not_reference_missing_command() {
        let mut s = test_state();
        s.status = leveler_client_protocol::RuntimeStatus::Error;
        let text = line_str(&crate::status_line::status_lines(&s, 80)[0]);
        assert!(
            !text.contains("/status"),
            "/status is not implemented; the hint must not point at it: {text:?}"
        );
    }

    #[test]
    fn workbench_renders_open_overlay_inline_instead_of_composer() {
        let mut s = test_state();
        s.overlay = Some(crate::overlay::Overlay::Approval(Box::new(
            crate::overlay::ApprovalOverlay::new(leveler_client_protocol::UiApprovalRequest {
                grant: None,
                requires_human_consent: false,
                id: leveler_client_protocol::ApprovalId::new("r1"),
                tool: "run_command".into(),
                summary: "git push".into(),
                command: Some("git push".into()),
                risks: vec!["将访问网络".into()],
                reason_code: None,
                call_id: None,
                always_persists: true,
            }),
        )));
        // A user turn suppresses the splash card so only overlay chrome remains.
        s.transcript.push_user("推送一下".into());
        let text = render_text(&mut s, 80, 30);
        assert!(
            text.contains("执行命令") && text.contains('─'),
            "the decision is cut off by a rule: {text}"
        );
        assert!(
            !text.contains("等待审批"),
            "the strip repeats the card: {text}"
        );
        assert!(text.contains("拒绝"), "{text}");
        assert!(text.contains("git push"), "{text}");
        // The overlay takes the composer's slot: no composer prompt on screen.
        assert!(
            !text.contains('›'),
            "composer must be hidden while an overlay is open: {text}"
        );
    }

    /// An open interaction adds no panel of its own.
    ///
    /// The cards used to raise an `elevated` block of their own over the
    /// composer's `input` plane, which read as a dialog box in a conversation
    /// that has none. Every row of the decision now sits on the conversation's
    /// background, cut off from it by the ordinary divider above.
    #[test]
    fn an_open_interaction_paints_no_panel_of_its_own() {
        use leveler_client_protocol::{ClarificationId, UiApprovalRequest, UiClarificationRequest};
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;
        let theme = Theme::default();

        let approval = crate::overlay::Overlay::Approval(Box::new(
            crate::overlay::ApprovalOverlay::new(UiApprovalRequest {
                grant: None,
                requires_human_consent: false,
                id: leveler_client_protocol::ApprovalId::new("r1"),
                tool: "run_command".into(),
                summary: "git push".into(),
                command: Some("git push".into()),
                risks: vec!["将访问网络".into()],
                reason_code: None,
                call_id: None,
                always_persists: true,
            }),
        ));
        let clarification = crate::overlay::Overlay::Clarification(Box::new(
            crate::overlay::ClarificationOverlay::new(UiClarificationRequest::single(
                ClarificationId::new("c1"),
                "你想让我开哪个窗口？",
                vec!["浏览器窗口".into(), "新终端窗口".into()],
            )),
        ));

        // A picker is an interaction too: it opens on the same rule.
        let picker =
            crate::overlay::Overlay::ModelPicker(Box::new(crate::overlay::SelectionModel::new(
                "选择模型",
                vec![
                    crate::overlay::SelectionOption::new("deepseek/v3", "deepseek/v3"),
                    crate::overlay::SelectionOption::new("glm/5", "glm/5"),
                ],
                false,
            )));

        for (overlay, hint) in [
            (approval, "Esc 拒绝"),
            (clarification, "Esc 返回"),
            (picker, "Esc 返回"),
        ] {
            let mut s = test_state();
            s.theme = theme.clone();
            s.overlay = Some(overlay);
            s.transcript.push_user("推送一下".into());
            let backend = TestBackend::new(80, 30);
            let mut terminal = Terminal::new(backend).unwrap();
            terminal.draw(|frame| render(frame, &mut s)).unwrap();
            let buf = terminal.backend().buffer().clone();
            let width = buf.area.width;
            let row_text = |y: u16| -> String {
                let mut out = String::new();
                let mut x = 0u16;
                while x < width {
                    let sym = buf.cell((x, y)).map(|c| c.symbol()).unwrap_or(" ");
                    out.push_str(sym);
                    x += sym.width().max(1) as u16;
                }
                out
            };
            let hint_y = (0..buf.area.height)
                .find(|y| row_text(*y).contains(hint))
                .unwrap_or_else(|| panic!("no hint row for {hint:?}"));
            let rule_y = (0..hint_y)
                .rev()
                .find(|y| {
                    let text = row_text(*y);
                    let trimmed = text.trim();
                    trimmed.chars().count() > 3 && trimmed.chars().all(|c| c == '─')
                })
                .expect("the decision rule row");
            for y in rule_y..=hint_y {
                for x in 0..width {
                    let cell = buf.cell((x, y)).expect("a painted cell");
                    assert!(
                        cell.bg != theme.surface.elevated && cell.bg != theme.surface.input,
                        "a panel behind the decision at ({x},{y}): {:?}",
                        cell.bg
                    );
                }
            }
            // And the rule itself is the divider, not a focus ring.
            let first = (0..width)
                .find(|x| buf.cell((*x, rule_y)).map(|c| c.symbol()) == Some("─"))
                .expect("the rule's first cell");
            assert_eq!(
                buf.cell((first, rule_y)).map(|c| c.fg),
                Some(theme.border.normal),
                "the decision opens on the conversation's own divider"
            );
        }
    }

    /// A text question puts the terminal cursor in its input; a choice list
    /// does not, because its focus marker is a cell in the list.
    #[test]
    fn clarification_overlay_places_cursor_on_its_input() {
        let s = test_state();
        let overlay = crate::overlay::Overlay::Clarification(Box::new(
            crate::overlay::ClarificationOverlay::new(
                leveler_client_protocol::UiClarificationRequest::single(
                    leveler_client_protocol::ClarificationId::new("c1"),
                    "补充要求？",
                    vec![],
                ),
            ),
        ));
        // The shared overlay content builder feeds both the workbench inline
        // box and the modal path; the cursor must land on the text input.
        let (title, lines, cursor) =
            crate::overlay::content_lines(&overlay, &s.theme, 76, s.locale);
        let joined = lines.iter().map(line_str).collect::<Vec<_>>().join("\n");
        assert!(
            title.contains("补充要求？") || joined.contains("补充要求？"),
            "{title} / {joined}"
        );
        assert!(
            cursor.is_some(),
            "clarification input needs a visible cursor"
        );

        let choice = crate::overlay::Overlay::Clarification(Box::new(
            crate::overlay::ClarificationOverlay::new(
                leveler_client_protocol::UiClarificationRequest::single(
                    leveler_client_protocol::ClarificationId::new("c2"),
                    "选哪个？",
                    vec!["A".into(), "B".into()],
                ),
            ),
        ));
        let (_, lines, cursor) = crate::overlay::content_lines(&choice, &s.theme, 76, s.locale);
        assert!(cursor.is_none(), "a list needs no terminal cursor");
        let rows: Vec<String> = lines.iter().map(line_str).collect();
        assert!(
            rows.iter().any(|r| r.starts_with('❯')),
            "the list marks focus in a cell instead: {rows:#?}"
        );
        // The explicit waiting-state copy is asserted on the live status line in
        // status_line::tests::clarification_overlay_is_awaiting_user.
    }

    /// The focused option is marked with a cursor, not with a digit typed
    /// into the answer field: the answer is the option the arrows are on.
    #[test]
    fn the_focused_option_carries_the_cursor_marker() {
        let s = test_state();
        let mut ov = crate::overlay::ClarificationOverlay::new(
            leveler_client_protocol::UiClarificationRequest::single(
                leveler_client_protocol::ClarificationId::new("c1"),
                "选哪个？",
                vec!["保留".into(), "替换".into()],
            ),
        );
        // Arrows, not digits: the second option takes the cursor.
        ov.on_key(crossterm::event::KeyEvent::new(
            crossterm::event::KeyCode::Down,
            crossterm::event::KeyModifiers::empty(),
        ));
        let overlay = crate::overlay::Overlay::Clarification(Box::new(ov));
        let (_, lines, _) = crate::overlay::content_lines(&overlay, &s.theme, 76, s.locale);
        let rows: Vec<String> = lines.iter().map(line_str).collect();
        let marked: Vec<&String> = rows.iter().filter(|r| r.starts_with('❯')).collect();
        assert_eq!(marked.len(), 1, "exactly one row is focused: {rows:#?}");
        assert!(
            marked[0].starts_with("❯ 2. 替换"),
            "the cursor moved to the second numbered row: {rows:#?}"
        );
        assert!(
            rows.iter().any(|r| r.starts_with("  1. 保留")),
            "the first row keeps its number and focus column: {rows:#?}"
        );
        assert!(
            !rows
                .iter()
                .any(|r| r.starts_with("  1. 保留") && r.contains('❯')),
            "focus is not color-only: {rows:#?}"
        );
    }

    #[test]
    fn an_answered_single_choice_marks_the_option_it_recorded() {
        let s = test_state();
        let mut ov = crate::overlay::ClarificationOverlay::new(
            leveler_client_protocol::UiClarificationRequest::single(
                leveler_client_protocol::ClarificationId::new("c1"),
                "选哪个？",
                vec!["保留".into(), "替换".into()],
            ),
        );
        ov.on_key(crossterm::event::KeyEvent::new(
            crossterm::event::KeyCode::Down,
            crossterm::event::KeyModifiers::empty(),
        ));
        ov.on_key(crossterm::event::KeyEvent::new(
            crossterm::event::KeyCode::Enter,
            crossterm::event::KeyModifiers::empty(),
        ));
        let overlay = crate::overlay::Overlay::Clarification(Box::new(ov));
        let (_, lines, _) = crate::overlay::content_lines(&overlay, &s.theme, 76, s.locale);
        let rows: Vec<String> = lines.iter().map(line_str).collect();
        let chosen: Vec<&String> = rows.iter().filter(|r| r.contains('✓')).collect();
        assert_eq!(chosen.len(), 1, "one recorded pick is marked: {rows:#?}");
        assert!(chosen[0].contains("替换"), "{rows:#?}");
    }

    #[test]
    fn completed_turn_renders_a_summary_divider() {
        let mut s = test_state();
        s.status = leveler_client_protocol::RuntimeStatus::Busy;
        s.elapsed_secs = 261;
        for (id, path) in [("t1", "src/lib.rs"), ("t2", "src/main.rs")] {
            let id = ToolCallId::new(id);
            crate::reducer::reduce(
                &mut s,
                crate::action::Action::Runtime(
                    leveler_client_protocol::RuntimeEvent::ToolCallStarted {
                        id: id.clone(),
                        name: "read".into(),
                        arguments: serde_json::json!({ "path": path }).to_string(),
                        parallel: false,
                        model_step: None,
                        answer_effect: None,
                    },
                ),
            );
            crate::reducer::reduce(
                &mut s,
                crate::action::Action::Runtime(
                    leveler_client_protocol::RuntimeEvent::ToolCallCompleted {
                        exit_code: None,
                        stop: None,
                        id,
                        ok: true,
                        preview: "ok".into(),
                        duration_ms: 20,
                        applied_diff: None,
                    },
                ),
            );
        }
        // A completion footer is a claim about an answer, so the turn has to
        // have committed one (§12) before it may show.
        for event in [
            leveler_client_protocol::RuntimeEvent::AssistantMessageStarted {
                message_id: leveler_client_protocol::MessageId::new("m-final"),
            },
            leveler_client_protocol::RuntimeEvent::AssistantTextDelta {
                message_id: leveler_client_protocol::MessageId::new("m-final"),
                delta: "两个文件都读过了。".into(),
            },
            leveler_client_protocol::RuntimeEvent::AssistantMessageCompleted {
                message_id: leveler_client_protocol::MessageId::new("m-final"),
            },
            leveler_client_protocol::RuntimeEvent::TurnCompleted,
        ] {
            crate::reducer::reduce(&mut s, crate::action::Action::Runtime(event));
        }

        let rendered: Vec<String> = crate::conversation::build::build_conversation_lines(&s, 80)
            .iter()
            .map(line_str)
            .collect();
        let marker = rendered
            .iter()
            .position(|line| line.contains("已完成"))
            .unwrap_or_else(|| panic!("completion marker missing: {}", rendered.join("\n")));
        assert!(
            rendered[marker].contains("2 次工具"),
            "{:?}",
            rendered[marker]
        );
        assert!(
            rendered[marker].contains("4m 21s"),
            "{:?}",
            rendered[marker]
        );

        s.transcript.push_user("继续".into());
        assert!(matches!(
            &s.transcript.items()[s.transcript.items().len() - 2],
            TranscriptItem::TurnEnd(end)
                if end.status == crate::transcript::TurnEndStatus::Completed
        ));
    }

    #[test]
    fn failed_turn_renders_a_stopped_divider() {
        let mut s = test_state();
        s.status = leveler_client_protocol::RuntimeStatus::Busy;
        crate::reducer::reduce(
            &mut s,
            crate::action::Action::Runtime(leveler_client_protocol::RuntimeEvent::TurnFailed {
                error: "boom".into(),
                failure: None,
                recovery: None,
            }),
        );
        let joined: String = crate::conversation::build::build_conversation_lines(&s, 80)
            .iter()
            .map(line_str)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(joined.contains("✗ 失败"), "{joined}");
    }

    #[test]
    fn a_structured_failure_shows_the_reason_without_dumping_the_legacy_error() {
        use leveler_client_protocol::{
            FailureCategory, FailureDelivery, FailureRetryability, FailureSource, UiFailure,
        };
        let mut s = test_state();
        s.status = leveler_client_protocol::RuntimeStatus::Busy;
        let raw = r#"{"error":{"message":"tools.function.parameters is not a valid moonshot flavored json schema"}}"#;
        crate::reducer::reduce(
            &mut s,
            crate::action::Action::Runtime(leveler_client_protocol::RuntimeEvent::TurnFailed {
                error: format!("execution error: model error [InvalidRequest]: {raw}"),
                failure: Some(UiFailure {
                    category: FailureCategory::InvalidRequest,
                    source: FailureSource::Provider,
                    provider: Some("moonshot".into()),
                    model: None,
                    provider_code: None,
                    request_id: None,
                    transport_fault: None,
                    status: Some(400),
                    retries: None,
                    retryability: FailureRetryability::Never,
                    delivery: FailureDelivery::Responded,
                    summary: "模型服务拒绝了当前请求。".into(),
                    detail:
                        "tools.function.parameters is not a valid moonshot flavored json schema"
                            .into(),
                }),
                recovery: None,
            }),
        );
        // ONE terminal failure → ONE primary block.
        let failures = s
            .transcript
            .items()
            .iter()
            .filter(|i| matches!(i, crate::transcript::TranscriptItem::Failure(_)))
            .count();
        assert_eq!(failures, 1, "one failure must be presented once");
        let failure = s
            .transcript
            .items()
            .iter()
            .position(|it| matches!(it, TranscriptItem::Failure(_)))
            .unwrap();
        let collapsed = crate::conversation::build::build_conversation_lines(&s, 120)
            .iter()
            .map(line_str)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(collapsed.contains("▸ ✗ 请求失败"));
        assert!(!collapsed.contains("not a valid"));
        let header = s
            .conversation_lines_and_hits(120)
            .1
            .iter()
            .find(|(_, item)| *item == failure)
            .copied()
            .expect("failure header is a real click target");
        assert_eq!(header.1, failure);
        crate::conversation::interaction::toggle_fold(&mut s, failure);
        let joined: String = crate::conversation::build::build_conversation_lines(&s, 120)
            .iter()
            .map(line_str)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            joined.contains("模型服务拒绝了当前请求 (HTTP 400)"),
            "{joined}"
        );
        assert!(joined.contains("moonshot · invalid_request"), "{joined}");
        assert!(
            joined.contains("flavored json schema"),
            "the specific reason must be immediately visible:\n{joined}"
        );
        assert!(
            !joined.contains("execution error:"),
            "legacy error must not repeat: {joined}"
        );
        assert!(
            !joined.contains("{\"error\""),
            "raw payload must not be dumped: {joined}"
        );
        assert!(!joined.contains("Ctrl+O 查看详情"));
    }

    /// The inline detail names every machine fact the runtime proved, so a user
    /// report carries the provider, model, status, vendor code and request id
    /// without anyone parsing a payload.
    #[test]
    fn a_failure_detail_names_the_provider_facts_without_disclosure() {
        use leveler_client_protocol::{
            FailureCategory, FailureDelivery, FailureRetryability, FailureSource, UiFailure,
        };
        let mut s = test_state();
        s.status = leveler_client_protocol::RuntimeStatus::Busy;
        crate::reducer::reduce(
            &mut s,
            crate::action::Action::Runtime(leveler_client_protocol::RuntimeEvent::TurnFailed {
                error: "legacy".into(),
                failure: Some(UiFailure {
                    category: FailureCategory::InvalidRequest,
                    source: FailureSource::Provider,
                    provider: Some("kimi".into()),
                    model: Some("k3".into()),
                    provider_code: Some("invalid_request".into()),
                    request_id: Some("req_live_1".into()),
                    transport_fault: None,
                    status: Some(400),
                    retries: None,
                    retryability: FailureRetryability::Never,
                    delivery: FailureDelivery::Responded,
                    summary: "模型服务拒绝了当前请求。".into(),
                    detail: "tools.function.parameters is not a valid json schema".into(),
                }),
                recovery: None,
            }),
        );
        let failure = s
            .transcript
            .items()
            .iter()
            .position(|it| matches!(it, TranscriptItem::Failure(_)))
            .unwrap();
        let collapsed = crate::conversation::build::build_conversation_lines(&s, 120)
            .iter()
            .map(line_str)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(collapsed.contains("▸ ✗ 请求失败"));
        assert!(!collapsed.contains("not a valid"));
        let header = s
            .conversation_lines_and_hits(120)
            .1
            .iter()
            .find(|(_, item)| *item == failure)
            .copied()
            .expect("failure header is a real click target");
        assert_eq!(header.1, failure);
        crate::conversation::interaction::toggle_fold(&mut s, failure);
        let default: String = crate::conversation::build::build_conversation_lines(&s, 120)
            .iter()
            .map(line_str)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            default.contains("kimi · invalid_request · HTTP 400"),
            "the status must ride the always-visible subtitle:\n{default}"
        );
        for needle in [
            "kimi",
            "k3",
            "invalid_request",
            "400",
            "req_live_1",
            "not a valid json schema",
        ] {
            assert!(default.contains(needle), "missing {needle} in:\n{default}");
        }
    }

    #[test]
    fn consecutive_tool_calls_collapse_into_one_group_summary() {
        let mut s = test_state();
        let first = ToolCallId::new("t1");
        s.transcript.push_tool_started(
            first.clone(),
            "read".into(),
            r#"{"path":"README.md"}"#.into(),
            false,
            0,
            None,
            None,
        );
        s.transcript.complete_tool(
            &first,
            true,
            "README contents\nrest of the readme body".into(),
            10,
            None,
        );
        let second = ToolCallId::new("t2");
        s.transcript.push_tool_started(
            second.clone(),
            "grep".into(),
            r#"{"pattern":"TODO","path":"crates"}"#.into(),
            false,
            0,
            None,
            None,
        );
        s.transcript
            .complete_tool(&second, false, "grep failed loudly".into(), 20, None);
        // Close the group: only a CLOSED settled batch is history.
        s.transcript.begin_assistant(MessageId::new("m-done"));

        // A finished group states that it happened without a failure count;
        // the error text itself is one Ctrl+O away, so a run full of broken
        // calls stays readable.
        let auto: String = crate::conversation::build::build_conversation_lines(&s, 100)
            .iter()
            .map(line_str)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            auto.contains("读取 1 次")
                && auto.contains("搜索 1 次")
                && !auto.contains("个失败")
                && !auto.contains('✗'),
            "a finished group states its lifecycle, not the tool failure: {auto}"
        );
        if let Some(TranscriptItem::ToolGroup(group)) = s.transcript.items().last() {
            assert!(!group.expanded(), "failed groups must not auto-expand");
        }
        assert!(
            !auto.contains("rest of the readme body"),
            "collapsed group must not leak tool output: {auto}"
        );

        // The parent restores headers; the keyboard explicitly requests each
        // member's output through that member's own display state.
        let target = crate::conversation::build::keyboard_expand_target(&s).unwrap();
        crate::conversation::interaction::toggle_fold(&mut s, target);
        for (item, call) in crate::conversation::build::keyboard_detail_calls(&s, target) {
            s.transcript.set_call_expanded(item, call, true);
        }
        let open: String = crate::conversation::build::build_conversation_lines(&s, 100)
            .iter()
            .map(line_str)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            open.contains("grep failed loudly"),
            "expanding must expose the error: {open}"
        );

        // Expand the (only) group via its own flag — not a global blast.
        for item in s.transcript.items_mut() {
            if let TranscriptItem::ToolGroup(group) = item {
                group.display = crate::fold::DisplayMode::Expanded;
            }
        }
        let expanded: String = crate::conversation::build::build_conversation_lines(&s, 100)
            .iter()
            .map(line_str)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            expanded.contains("README") || expanded.contains("读取") || expanded.contains("检查"),
            "{expanded}"
        );
        assert!(
            expanded.contains("TODO") || expanded.contains("搜索"),
            "{expanded}"
        );
        assert!(expanded.contains("grep failed loudly"), "{expanded}");
    }

    #[test]
    fn active_structured_plan_is_visible_in_the_plan_panel() {
        let mut s = test_state();
        s.status = leveler_client_protocol::RuntimeStatus::Busy;
        s.plan = Some(leveler_client_protocol::UiPlan {
            steps: vec![
                leveler_client_protocol::UiPlanStep {
                    index: 0,
                    description: "读取约束与现状".into(),
                    status: leveler_client_protocol::PlanStepStatus::Done,
                },
                leveler_client_protocol::UiPlanStep {
                    index: 1,
                    description: "修复运行链".into(),
                    status: leveler_client_protocol::PlanStepStatus::Running,
                },
            ],
            state: Default::default(),
        });

        let text = render_text(&mut s, 100, 32);
        assert!(text.contains("计划"), "{text}");
        assert!(
            text.contains("修复运行链"),
            "the running step stays on the panel: {text}"
        );
        assert!(
            !text.contains("读取约束与现状"),
            "a settled step no longer claims a row: {text}"
        );
    }

    #[test]
    fn a_long_plan_stays_one_summary_row_on_the_workbench() {
        let mut s = test_state();
        s.status = leveler_client_protocol::RuntimeStatus::Busy;
        s.plan = Some(leveler_client_protocol::UiPlan {
            steps: (0..8)
                .map(|index| leveler_client_protocol::UiPlanStep {
                    index,
                    description: format!("计划步骤{}", index + 1),
                    status: match index {
                        0..=5 => leveler_client_protocol::PlanStepStatus::Done,
                        6 => leveler_client_protocol::PlanStepStatus::Running,
                        _ => leveler_client_protocol::PlanStepStatus::Pending,
                    },
                })
                .collect(),
            state: Default::default(),
        });

        let text = render_text(&mut s, 100, 40);
        assert!(text.contains("计划 6/8"), "{text}");
        assert!(text.contains("计划步骤7 ↗"), "{text}");
        for index in 1..=6 {
            assert!(!text.contains(&format!("计划步骤{index}")), "{text}");
        }
        assert!(
            !text.contains("计划步骤8"),
            "pending steps belong to the full plan page: {text}"
        );
        assert!(
            !text.contains("已完成 6/8"),
            "the fraction carries the done count, once: {text}"
        );
    }

    #[test]
    fn a_long_plan_in_a_short_terminal_keeps_the_running_summary_and_link() {
        let mut s = test_state();
        s.status = leveler_client_protocol::RuntimeStatus::Busy;
        s.plan = Some(leveler_client_protocol::UiPlan {
            steps: (0..20)
                .map(|index| leveler_client_protocol::UiPlanStep {
                    index,
                    description: format!("计划步骤{:02}", index + 1),
                    status: match index {
                        0..=5 => leveler_client_protocol::PlanStepStatus::Done,
                        6 => leveler_client_protocol::PlanStepStatus::Running,
                        _ => leveler_client_protocol::PlanStepStatus::Pending,
                    },
                })
                .collect(),
            state: Default::default(),
        });

        let text = render_text(&mut s, 100, 22);
        assert!(
            text.contains("计划步骤07"),
            "the running step survives: {text}"
        );
        assert!(
            text.contains("↗"),
            "the full-plan affordance survives: {text}"
        );
        assert!(text.contains("计划 6/20"), "{text}");
        for index in 1..=6 {
            assert!(
                !text.contains(&format!("计划步骤{index:02}")),
                "a finished step stays hidden even when the panel is squeezed: {text}"
            );
        }
    }

    #[test]
    fn composer_window_follows_cursor_above_the_fold() {
        let mut s = test_state();
        let text = (0..12)
            .map(|i| format!("line{i}"))
            .collect::<Vec<_>>()
            .join("\n");
        s.composer.replace(text);
        for _ in 0..12 {
            s.composer.up();
        }
        assert_eq!(s.composer.cursor_row_col_display().0, 0);
        let (lines, (_, cy)) = super::composer_box_lines(&s, 40);
        let joined = lines.iter().map(line_str).collect::<Vec<_>>().join("\n");
        assert!(
            joined.contains("line0"),
            "the visible window must follow the cursor row: {joined}"
        );
        // With borders, content starts at row 1 (row 0 is ╭──╮).
        assert_eq!(cy, 1, "cursor on first content row under top border");
        // Content + top/bottom borders.
        assert!(
            lines.len() <= super::COMPOSER_MAX_ROWS + 2,
            "composer overflowed max rows: {}",
            lines.len()
        );
        assert!(
            joined.contains('╭') && joined.contains('│') && joined.contains('╰'),
            "bordered input expected: {joined}"
        );
    }

    #[test]
    fn shell_mode_changes_only_the_composer_marker() {
        let mut s = test_state();
        s.composer.replace("cat readme.md");
        let normal_rows = super::composer_visible_rows(&s, 60);
        let (normal, normal_caret) = super::composer_box_lines(&s, 60);
        s.input_mode = crate::shell_mode::InputMode::Shell;
        let shell_rows = super::composer_visible_rows(&s, 60);
        let (shell, shell_caret) = super::composer_box_lines(&s, 60);
        assert_eq!(
            normal_rows, shell_rows,
            "the mode marker must not resize the box"
        );
        assert_eq!(normal.len(), shell.len());
        assert_eq!(normal_caret, shell_caret);
        assert!(line_str(&normal[1]).contains("› cat readme.md"));
        assert!(line_str(&shell[1]).contains("! cat readme.md"));
    }

    #[test]
    fn long_single_line_soft_wraps_inside_box_width() {
        let mut s = test_state();
        // Wider than a 40-col box (inner after borders, minus "› ").
        s.composer.replace("1".repeat(80));
        let width = 40;
        let (lines, (cx, _cy)) = super::composer_box_lines(&s, width);
        for line in &lines {
            let w = line.width();
            assert!(
                w <= width,
                "composer row wider than box: width={w} max={width} line={line:?}"
            );
        }
        // Soft wrap + borders → more than 3 lines (top + ≥2 content + bottom).
        assert!(
            lines.len() >= 4,
            "expected soft-wrapped multi-row composer, got {} lines",
            lines.len()
        );
        assert!(
            (cx as usize) < width,
            "cursor col {cx} past box width {width}"
        );
    }

    /// The caret's terminal column inside a rendered composer box. The
    /// editable buffer starts after `│` + inner pad + `› ` (column 4), so the
    /// caret column is that origin plus the buffer's DISPLAY width up to the
    /// cursor. Placeholder, ghost and suggestion are presentation and are not
    /// part of this number.
    fn composer_caret_col(state: &AppState, width: usize) -> u16 {
        let (_, (cx, _)) = super::composer_box_lines(state, width);
        cx
    }

    /// `│` (1) + inner pad (1) + `› ` (2): where the editable buffer begins.
    const COMPOSER_ORIGIN: u16 = 4;

    #[test]
    fn composer_caret_follows_the_buffer_by_display_width() {
        for text in [
            "",
            "a",
            "abc",
            "中",
            "中文",
            "这是什么意思",
            "abc中文def",
            "e\u{301}",
            "👍\u{1f3fd}",
            "👨\u{200d}👩\u{200d}👧\u{200d}👦",
        ] {
            let mut s = test_state();
            s.composer.replace(text);
            let expected = COMPOSER_ORIGIN + UnicodeWidthStr::width(text) as u16;
            assert_eq!(
                composer_caret_col(&s, 80),
                expected,
                "caret for {text:?} must sit at the buffer end, measured in \
                 terminal display columns"
            );
        }
    }

    #[test]
    fn composer_placeholder_never_moves_the_empty_caret() {
        // Empty buffer means caret grapheme 0: immediately after the prompt and
        // before the placeholder. Neither the placeholder's content nor the
        // terminal width may shift it.
        let s = test_state();
        assert!(s.composer.is_empty());
        assert_eq!(composer_caret_col(&s, 80), COMPOSER_ORIGIN);
        assert_eq!(composer_caret_col(&s, 48), COMPOSER_ORIGIN);
        assert_eq!(composer_caret_col(&s, 24), COMPOSER_ORIGIN);
    }

    #[test]
    fn composer_caret_never_splits_a_wide_glyph() {
        let mut s = test_state();
        s.composer.replace("中");
        // End of the buffer: after both cells of the wide glyph.
        assert_eq!(composer_caret_col(&s, 80), COMPOSER_ORIGIN + 2);
        // Back to the start: before the glyph, on the other legal boundary.
        s.composer.move_left();
        assert_eq!(composer_caret_col(&s, 80), COMPOSER_ORIGIN);
    }

    #[test]
    fn composer_caret_tracks_the_wrapped_row_and_column() {
        let mut s = test_state();
        s.composer.replace("中文中文中文");
        // 12 cols: inner 10, minus pad 1 → content 9, minus `› ` → room 7 per
        // row, so the line wraps as `中文中` / `文中文`.
        let (_, (cx, cy)) = super::composer_box_lines(&s, 12);
        assert_eq!(cy, 2, "caret belongs to the continuation row");
        assert_eq!(cx, COMPOSER_ORIGIN + 6, "caret ends the continuation row");
    }

    #[test]
    fn empty_composer_shows_a_visual_hint_without_mutating_the_buffer() {
        let s = test_state();
        let (lines, _) = super::composer_box_lines(&s, 48);
        let joined = lines.iter().map(line_str).collect::<Vec<_>>().join("\n");

        assert!(
            joined.contains("输入消息") || joined.contains("Type a message"),
            "empty composer hint missing: {joined}"
        );
        assert!(
            s.composer.is_empty(),
            "hint must not enter the input buffer"
        );
    }

    #[test]
    fn composer_hint_hidden_once_conversation_has_turns() {
        let mut s = test_state();
        s.transcript.push_user("你好".into());
        let (lines, _) = super::composer_box_lines(&s, 48);
        let joined = lines.iter().map(line_str).collect::<Vec<_>>().join("\n");
        assert!(
            !joined.contains("输入消息") && !joined.contains("Type a message"),
            "hint should not repeat after real turns: {joined}"
        );
    }

    #[test]
    fn composer_shows_slash_arg_ghost_without_mutating_buffer() {
        let mut s = test_state();
        s.composer.replace("/btw ");
        let (lines, _) = super::composer_box_lines(&s, 48);
        let joined = lines.iter().map(line_str).collect::<Vec<_>>().join("\n");
        assert!(
            joined.contains("<问题>") || joined.contains("<question>"),
            "ghost placeholder missing: {joined}"
        );
        assert_eq!(
            s.composer.text(),
            "/btw ",
            "ghost must not be written into the buffer"
        );

        s.composer.replace("/btw 你好");
        let (lines, _) = super::composer_box_lines(&s, 48);
        let joined = lines.iter().map(line_str).collect::<Vec<_>>().join("\n");
        assert!(
            !joined.contains("<问题>") && !joined.contains("<question>"),
            "ghost must clear once an argument is typed: {joined}"
        );
    }

    fn tool_item(name: &str, args: &str, ms: u64) -> ToolCallBlock {
        ToolCallBlock {
            timing: None,
            exit_code: None,
            output: String::new(),
            output_truncated: false,
            expanded: false,
            stop: Default::default(),
            id: ToolCallId::new("t"),
            name: name.into(),
            arguments: args.into(),
            status: ToolStatus::Ok,
            preview: Some("some output".into()),
            duration_ms: Some(ms),
            parallel: false,
            batch: None,
            started_elapsed_secs: 0,
            applied_diff: None,
            images: None,
            supersedes_refusal: false,
            plan_created: None,
            plan_steps: None,
        }
    }

    fn tool_render(call: &ToolCallBlock, expanded: bool) -> Vec<Line<'static>> {
        let mut lines = Vec::new();
        crate::tool_cell::tool_lines(
            call,
            &Theme::no_color(),
            100,
            expanded,
            crate::i18n::Locale::Zh.text(),
            &mut lines,
        );
        lines
    }

    #[test]
    fn successful_tool_call_renders_as_one_compact_line() {
        let item = tool_item("read", r#"{"path":"src/lib.rs"}"#, 2);
        let lines = tool_render(&item, false);
        assert_eq!(lines.len(), 1, "one line per quiet success: {lines:?}");
        let head = line_str(&lines[0]);
        assert!(
            head.contains("读取") && head.contains("src/lib.rs"),
            "verb + target on the same line: {head}"
        );
        assert!(!head.contains("ms"), "sub-second timing is noise: {head}");
    }

    #[test]
    fn slow_tool_call_shows_duration_in_seconds() {
        let item = tool_item(
            "run_command",
            r#"{"program":"cargo","args":["test"]}"#,
            13000,
        );
        let lines = tool_render(&item, false);
        let head = line_str(&lines[0]);
        assert!(head.contains("13.0s"), "slow call shows seconds: {head}");
    }

    #[test]
    fn consecutive_tool_calls_share_one_open_transcript_group() {
        let mut transcript = crate::transcript::TranscriptState::new();
        for id in ["t1", "t2"] {
            let id = ToolCallId::new(id);
            transcript.push_tool_started(
                id.clone(),
                "read".into(),
                "{}".into(),
                false,
                0,
                None,
                None,
            );
            transcript.complete_tool(&id, true, "ok".into(), 1, None);
        }
        assert_eq!(transcript.items().len(), 1);
        let TranscriptItem::ToolGroup(group) = &transcript.items()[0] else {
            panic!("tool burst must be stored as one group")
        };
        assert_eq!(group.calls.len(), 2);
        assert!(
            group.open,
            "group stays live until the next transcript block"
        );
        assert!(!super::item_is_final(&transcript.items()[0]));

        transcript.begin_assistant(MessageId::new("m2"));
        let TranscriptItem::ToolGroup(group) = &transcript.items()[0] else {
            unreachable!()
        };
        assert!(!group.open);
        assert!(super::item_is_final(&transcript.items()[0]));
    }

    #[test]
    fn apply_patch_shows_inline_diff_lines() {
        let patch = "*** Begin Patch\n*** Update File: src/a.rs\n@@\n context\n-let old = 1;\n+let new = 2;\n*** End Patch";
        let args = serde_json::json!({ "patch": patch }).to_string();
        let mut item = tool_item("apply_patch", &args, 5);
        // The runtime locates the change; the UI renders the located result.
        item.applied_diff = Some(
            "--- a/src/a.rs\n+++ b/src/a.rs\n@@ -1,3 +1,3 @@\n context\n-let old = 1;\n+let new = 2;\n"
                .into(),
        );
        let lines = tool_render(&item, false);
        let joined = lines.iter().map(line_str).collect::<Vec<_>>().join("\n");
        assert!(
            joined.contains("let old = 1;")
                && joined.contains("let new = 2;")
                && joined.contains('-')
                && joined.contains('+'),
            "the edit's diff must be visible inline: {joined}"
        );
        assert!(
            !joined.contains("Begin Patch") && !joined.contains("End Patch"),
            "patch envelope markers are noise: {joined}"
        );
    }

    #[test]
    fn apply_patch_with_raw_newline_json_still_shows_inline_diff() {
        let args = "{\"patch\":\"*** Begin Patch\n*** Update File: src/cli.ts\n@@\n-old\n+new\n*** End Patch\"}";
        let mut item = tool_item("apply_patch", args, 5);
        // Still in flight: the request is the only content that exists yet.
        item.status = ToolStatus::Running;
        let lines = tool_render(&item, false);
        let joined = lines.iter().map(line_str).collect::<Vec<_>>().join("\n");

        assert!(
            joined.contains("src/cli.ts"),
            "file heading missing: {joined}"
        );
        assert!(
            (joined.contains("- old")
                || joined.contains("-old")
                || joined.lines().any(|l| l.contains('-') && l.contains("old")))
                && (joined.contains("+ new")
                    || joined.contains("+new")
                    || joined.lines().any(|l| l.contains('+') && l.contains("new"))),
            "raw-newline patch diff missing: {joined}"
        );
        assert!(
            !joined.contains("{\"patch\""),
            "raw JSON wrapper should not leak into patch display: {joined}"
        );
    }

    /// §6: an applied diff is the change itself, so the disclosure has no say
    /// over it. This test used to assert the opposite — that a 40-line patch
    /// showed its two ends plus a count of what was hidden, with `Ctrl+O` the
    /// only way to print the middle. Default is now the complete diff, which is
    /// what Grok Build's edit blocks do.
    #[test]
    fn a_long_inline_diff_is_complete_without_any_key() {
        let body: String = (0..40).map(|i| format!("+line {i}\n")).collect();
        let patch = format!("*** Begin Patch\n*** Update File: src/a.rs\n@@\n{body}*** End Patch");
        let args = serde_json::json!({ "patch": patch }).to_string();
        let mut item = tool_item("apply_patch", &args, 5);
        let applied: String = (0..40).map(|i| format!("+line {i}\n")).collect();
        item.applied_diff = Some(format!(
            "--- a/src/a.rs\n+++ b/src/a.rs\n@@ -0,0 +1,40 @@\n{applied}"
        ));

        let shown = tool_render(&item, false)
            .iter()
            .map(line_str)
            .collect::<Vec<_>>()
            .join("\n");
        for i in [0usize, 15, 20, 30, 39] {
            assert!(
                shown.contains(&format!("line {i}")),
                "every row is painted by default, missing line {i}: {shown}"
            );
        }
        assert!(
            !shown.contains("还有"),
            "nothing is hidden behind a fold hint: {shown}"
        );
    }

    #[test]
    fn failed_tool_output_is_available_in_expanded_details() {
        let item = ToolCallBlock {
                       timing: None,
            exit_code: None,
            output: String::new(),
            output_truncated: false,
            expanded: false,
            stop: Default::default(),
            id: ToolCallId::new("t"),
            name: "apply_patch".into(),
            arguments: "{}".into(),
            status: ToolStatus::Failed,
            preview: Some(
                "failed to apply hunk: could not find expected lines:\n    let a = 1;\n    let b = 2;"
                    .into(),
            ),
            duration_ms: Some(1),
            parallel: false,
            batch: None,
            started_elapsed_secs: 0,
            applied_diff: None,
            images: None,
            supersedes_refusal: false,
            plan_created: None,
            plan_steps: None,
        };
        let lines = tool_render(&item, true);
        let joined = lines.iter().map(line_str).collect::<Vec<_>>().join("\n");
        assert!(
            joined.contains("let a = 1;"),
            "the error detail must be visible after expanding the group: {joined}"
        );
    }

    #[test]
    fn read_success_hides_noisy_preview_until_expanded() {
        let item = ToolCallBlock {
            timing: None,
            exit_code: None,
            output: String::new(),
            output_truncated: false,
            expanded: false,
            stop: Default::default(),
            id: ToolCallId::new("t1"),
            name: "read".into(),
            arguments: r#"{"path":"README.md"}"#.into(),
            status: ToolStatus::Ok,
            preview: Some("     1\t# README\n     2\tlots of content".into()),
            duration_ms: Some(1),
            parallel: false,
            batch: None,
            started_elapsed_secs: 0,
            applied_diff: None,
            images: None,
            supersedes_refusal: false,
            plan_created: None,
            plan_steps: None,
        };
        let folded = tool_render(&item, false);
        let text = folded
            .iter()
            .flat_map(|l| l.spans.iter().map(|s| s.content.as_ref()))
            .collect::<String>();
        assert!(text.contains("README.md"));
        assert!(!text.contains("lots of content"));

        let expanded = tool_render(&item, true);
        let text = expanded
            .iter()
            .flat_map(|l| l.spans.iter().map(|s| s.content.as_ref()))
            .collect::<String>();
        assert!(text.contains("lots of content"));
    }

    #[test]
    fn update_goal_success_hides_internal_preview() {
        let item = ToolCallBlock {
            timing: None,
            exit_code: None,
            output: String::new(),
            output_truncated: false,
            expanded: false,
            stop: Default::default(),
            id: ToolCallId::new("g1"),
            name: "update_goal".into(),
            arguments: r#"{"status":"complete","summary":"完成了对示例 CLI 项目的安装验证"}"#
                .into(),
            status: ToolStatus::Ok,
            preview: Some("Goal resolved.".into()),
            duration_ms: Some(1),
            parallel: false,
            batch: None,
            started_elapsed_secs: 0,
            applied_diff: None,
            images: None,
            supersedes_refusal: false,
            plan_created: None,
            plan_steps: None,
        };
        let lines = tool_render(&item, false);
        let text = lines
            .iter()
            .flat_map(|l| l.spans.iter().map(|s| s.content.as_ref()))
            .collect::<String>();
        assert!(text.contains("目标收尾"));
        assert!(text.contains("完成：完成了对示例 CLI 项目的安装验证"));
        assert!(!text.contains("update_goal"));
        assert!(!text.contains("Goal resolved"));
        assert!(!text.contains('{'));
        // Collapsed: only the compact head row (noisy success).
        assert_eq!(
            lines.len(),
            1,
            "collapsed update_goal is one line: {lines:?}"
        );
    }

    #[test]
    fn update_goal_success_expands_full_summary_not_internal_preview() {
        let long = "已通过阅读 README.md, Cargo.toml, AGENTS.md 和目录结构, 确认这是一个 Rust 多 crate workspace 编程 Agent CLI，默认 Goal 模式需要 update_goal 显式结案。";
        let item = ToolCallBlock {
            timing: None,
            exit_code: None,
            output: String::new(),
            output_truncated: false,
            expanded: false,
            stop: Default::default(),
            id: ToolCallId::new("g2"),
            name: "update_goal".into(),
            arguments: serde_json::json!({
                "status": "complete",
                "summary": long,
            })
            .to_string(),
            status: ToolStatus::Ok,
            preview: Some("Goal resolved.".into()),
            duration_ms: Some(1),
            parallel: false,
            batch: None,
            started_elapsed_secs: 0,
            applied_diff: None,
            images: None,
            supersedes_refusal: false,
            plan_created: None,
            plan_steps: None,
        };
        // Collapsed head is width-clipped (may end with …).
        let collapsed = tool_render(&item, false);
        let collapsed_text = collapsed
            .iter()
            .flat_map(|l| l.spans.iter().map(|s| s.content.as_ref()))
            .collect::<String>();
        assert!(collapsed_text.contains("目标收尾"), "{collapsed_text}");
        assert!(
            !collapsed_text.contains("Goal resolved"),
            "{collapsed_text}"
        );

        // Ctrl+O expanded: full model summary, never the internal ok string.
        let expanded = tool_render(&item, true);
        let text = expanded
            .iter()
            .flat_map(|l| l.spans.iter().map(|s| s.content.as_ref()))
            .collect::<String>();
        // Body is wrap()'d, so a mid-phrase line break can insert indent between
        // words — check key fragments rather than one contiguous substring.
        assert!(
            text.contains("AGENTS.md")
                && text.contains("workspace")
                && text.contains("update_goal")
                && text.contains("显式结案"),
            "expanded body must show full summary: {text}"
        );
        assert!(
            !text.contains("Goal resolved"),
            "must not leak internal preview: {text}"
        );
        assert!(
            expanded.len() > 1,
            "expanded update_goal should add body lines: {expanded:?}"
        );
    }

    #[test]
    fn btw_surface_renders_markdown_bold_not_raw_asterisks() {
        let mut state = test_state();
        state.surface = crate::btw::SurfaceFocus::Btw;
        state.btw.begin("还没有完事吗？".into());
        state
            .btw
            .append("审查完成。**没有发现明显问题**。\n\n- 编译通过\n- 测试通过");
        state.btw.finish(crate::btw::BtwTurnState::Done, None);
        let text = render_text(&mut state, 80, 24);
        assert!(text.contains("没有发现明显问题"), "{text}");
        assert!(!text.contains("**"), "raw markdown markers: {text}");
        assert!(text.contains("编译通过"), "list content: {text}");
        assert!(text.contains("返回主线程"), "side-thread header: {text}");
    }
}
