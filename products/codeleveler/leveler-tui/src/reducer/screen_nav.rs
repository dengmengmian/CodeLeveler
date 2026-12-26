use crossterm::event::{KeyCode, KeyEvent};

use leveler_client_protocol::{ClientCommand, CommandId, NotificationLevel};

use crate::action::Effect;
use crate::screen::Screen;
use crate::state::{AppState, Notification};

fn page_size(state: &AppState) -> usize {
    // Rough page: the screen viewport minus header/status/composer chrome.
    (state.size.1 as usize).saturating_sub(4).max(1)
}

/// Scroll keys shared by the full-screen views' content panes.
fn scroll_screen_key(state: &mut AppState, key: &KeyEvent, line_keys: bool) -> bool {
    match key.code {
        KeyCode::Up | KeyCode::Char('k') if line_keys => {
            state.screen_scroll = state.screen_scroll.saturating_sub(1);
            true
        }
        KeyCode::Down | KeyCode::Char('j') if line_keys => {
            state.screen_scroll = state.screen_scroll.saturating_add(1);
            true
        }
        KeyCode::PageUp => {
            state.screen_scroll = state.screen_scroll.saturating_sub(page_size(state));
            true
        }
        KeyCode::PageDown => {
            state.screen_scroll = state.screen_scroll.saturating_add(page_size(state));
            true
        }
        KeyCode::Home if line_keys => {
            state.screen_scroll = 0;
            true
        }
        KeyCode::End if line_keys => {
            state.screen_scroll = usize::MAX;
            true
        }
        _ => false,
    }
}

/// Rows in a page's primary list, when the page has one.
fn list_len(state: &AppState) -> Option<usize> {
    match state.active_screen {
        Screen::Sessions => Some(state.sessions.len()),
        Screen::ForeignSessions => Some(state.foreign_sessions.sessions.len()),
        Screen::Diff => Some(state.diff.as_ref().map(|d| d.files.len()).unwrap_or(0)),
        Screen::Tools => Some(
            state
                .transcript
                .tool_calls()
                .into_iter()
                .filter(|b| state.tools_screen.filter.matches(b))
                .count(),
        ),
        _ => None,
    }
}

/// Move a list page's cursor by `delta` rows, clamped to the list. Keyboard
/// and wheel share it, so a page cannot have two different ideas of where its
/// own list ends.
pub(super) fn move_list_cursor(state: &mut AppState, delta: isize) {
    let Some(len) = list_len(state) else {
        return;
    };
    if len == 0 {
        return;
    }
    let current = match state.active_screen {
        Screen::Sessions => state.sessions_selected,
        Screen::ForeignSessions => state.foreign_sessions.selected,
        Screen::Diff => state.diff_selected,
        Screen::Tools => state.tools_screen.selected,
        _ => return,
    };
    let next = if delta < 0 {
        current.saturating_sub(delta.unsigned_abs())
    } else {
        (current + delta as usize).min(len - 1)
    };
    match state.active_screen {
        Screen::Sessions => state.sessions_selected = next,
        Screen::ForeignSessions => state.foreign_sessions.selected = next,
        Screen::Diff => state.diff_selected = next,
        Screen::Tools => state.tools_screen.selected = next,
        _ => {}
    }
}

/// One wheel notch over a page. A page whose body is a cursor over rows
/// scrolls by moving that cursor — the page's own way of bringing a row into
/// view; a page whose body is a document moves its own scroll offset. The
/// lists move one row per notch and the documents three lines, which is the
/// same split the jobs list already uses between its list and its log.
pub(super) fn wheel_page(state: &mut AppState, notches: isize) {
    match state.active_screen {
        Screen::Sessions | Screen::ForeignSessions | Screen::Diff | Screen::Tools => {
            move_list_cursor(state, notches)
        }
        Screen::Team => crate::multi_agent::select_team_delta(state, notches),
        Screen::Issue => crate::issue::move_selection(state, notches),
        Screen::Trace => state.trace.move_sel(notches),
        Screen::Context => match state.stats_section {
            crate::screen::StatsSection::Context => {
                crate::context::move_sel(&mut state.context, notches)
            }
            crate::screen::StatsSection::Usage => {
                let lines = (notches * 3).unsigned_abs();
                state.screen_scroll = if notches < 0 {
                    state.screen_scroll.saturating_sub(lines)
                } else {
                    state.screen_scroll.saturating_add(lines)
                }
            }
        },
        Screen::Clean => state.clean.move_selection(notches),
        Screen::Trust => crate::trust::wheel(state, notches),
        Screen::Skills => crate::skills::wheel(state, notches),
        Screen::Schedules => crate::schedules::wheel(state, notches),
        Screen::Bots => crate::bots::wheel(state, notches),
        Screen::Memory => crate::memory::wheel(state, notches),
        Screen::Find => crate::find::wheel(state, notches),
        Screen::Help => {
            let t = state.t();
            state.help.move_selection(notches, t);
        }
        // Everything else (Plan, Goal, Doctor, Shell) is a document
        // under a `screen_scroll` offset.
        _ => {
            let lines = (notches * 3).unsigned_abs();
            state.screen_scroll = if notches < 0 {
                state.screen_scroll.saturating_sub(lines)
            } else {
                state.screen_scroll.saturating_add(lines)
            };
        }
    }
}

/// A click landed on a page row the page itself published.
///
/// Selecting is the only thing a row click means on these pages: what a
/// SECOND click or an Enter does is the page's Enter binding, which the
/// keyboard already owns. A row whose key does not parse back into an index
/// selects nothing — the page never guesses which row the user meant.
pub(super) fn select_row(state: &mut AppState, key: &str) -> Vec<Effect> {
    match state.active_screen {
        // The child list is keyed by stable identity, not by position.
        Screen::Team => {
            state.team_selected = Some(key.to_string());
            state.page_focus = crate::layout::SplitFocus::Primary;
            state.page_scroll = 0;
        }
        Screen::Sessions => {
            if let Some(index) = state.sessions.iter().position(|s| s.id.as_str() == key) {
                state.sessions_selected = index;
            } else if let Ok(index) = key.parse::<usize>() {
                state.sessions_selected = index;
            }
        }
        Screen::ForeignSessions => {
            if let Some(index) = state
                .foreign_sessions
                .sessions
                .iter()
                .position(|session| session.native_id == key)
            {
                state.foreign_sessions.selected = index;
            } else if let Ok(index) = key.parse::<usize>() {
                state.foreign_sessions.selected =
                    index.min(state.foreign_sessions.sessions.len().saturating_sub(1));
            }
        }
        Screen::Diff => {
            if let Some(index) = state
                .diff
                .as_ref()
                .and_then(|diff| diff.files.iter().position(|file| file.path == key))
            {
                state.diff_selected = index;
            } else if let Ok(index) = key.parse::<usize>() {
                state.diff_selected = index;
            }
        }
        Screen::Tools => {
            let calls: Vec<_> = state
                .transcript
                .tool_calls()
                .into_iter()
                .filter(|block| state.tools_screen.filter.matches(block))
                .collect();
            if let Some(index) = calls.iter().position(|block| block.id.as_str() == key) {
                state.tools_screen.selected = index;
                state.screen_scroll = 0;
            } else if let Ok(index) = key.parse::<usize>() {
                state.tools_screen.selected = index;
                state.screen_scroll = 0;
            }
        }
        Screen::Trace => {
            if let Some(index) = state
                .trace
                .filtered()
                .iter()
                .position(|row| row.sequence.to_string() == key)
            {
                state.trace.selected = index;
            } else if let Ok(index) = key.parse::<usize>() {
                state.trace.selected = index;
            }
        }
        Screen::Context => {
            if let Ok(index) = key.parse::<usize>() {
                state.context.selected = index;
            }
        }
        Screen::Clean => {
            if let Ok(index) = key.parse::<usize>() {
                state.clean.selected = index;
            }
        }
        Screen::Trust => crate::trust::select_row(state, key),
        Screen::Skills => crate::skills::select_row(state, key),
        Screen::Schedules => crate::schedules::select_row(state, key),
        Screen::Bots => crate::bots::select_row(state, key),
        Screen::Memory => crate::memory::select_row(state, key),
        Screen::Find => crate::find::select_row(state, key),
        Screen::Help => {
            let t = state.t();
            let index = state
                .help
                .matches(t)
                .iter()
                .position(|entry| entry.binding == key)
                .or_else(|| key.parse::<usize>().ok());
            if let Some(index) = index {
                state.help.select(index, t);
            }
        }
        _ => {}
    }
    Vec::new()
}

/// Handle keys for a full-screen view (Tools today). Esc returns to the
/// conversation.
pub(super) fn handle_screen_key(state: &mut AppState, key: KeyEvent) -> Vec<Effect> {
    if let Some(effects) = crate::workspace::chrome_key(state, &key) {
        return effects;
    }
    if state.page_focus == crate::layout::SplitFocus::Detail
        && matches!(
            state.active_screen,
            Screen::Diff
                | Screen::Tools
                | Screen::Settings
                | Screen::Mcp
                | Screen::Tasks
                | Screen::Team
                | Screen::Trace
        )
    {
        match key.code {
            KeyCode::Up | KeyCode::Char('k') => {
                state.page_scroll = state.page_scroll.saturating_sub(1);
                return Vec::new();
            }
            KeyCode::Down | KeyCode::Char('j') => {
                state.page_scroll = state.page_scroll.saturating_add(1);
                return Vec::new();
            }
            KeyCode::PageUp => {
                state.page_scroll = state.page_scroll.saturating_sub(10);
                return Vec::new();
            }
            KeyCode::PageDown => {
                state.page_scroll = state.page_scroll.saturating_add(10);
                return Vec::new();
            }
            KeyCode::Home => {
                state.page_scroll = 0;
                return Vec::new();
            }
            KeyCode::End => {
                state.page_scroll = usize::MAX;
                return Vec::new();
            }
            _ => {}
        }
    }
    // A pageful, and the list's ends, for every cursor list. The detail pane
    // handled its own PageUp/PageDown above; recording and document pages
    // keep their own scroll keys.
    if state.page_focus != crate::layout::SplitFocus::Detail
        && matches!(
            state.active_screen,
            Screen::Sessions | Screen::ForeignSessions | Screen::Diff | Screen::Tools
        )
    {
        match key.code {
            KeyCode::PageUp => {
                move_list_cursor(state, -10);
                return Vec::new();
            }
            KeyCode::PageDown => {
                move_list_cursor(state, 10);
                return Vec::new();
            }
            KeyCode::Home => {
                if let Some(len) = list_len(state) {
                    move_list_cursor(state, -(len as isize));
                }
                return Vec::new();
            }
            KeyCode::End => {
                if let Some(len) = list_len(state) {
                    move_list_cursor(state, len as isize);
                }
                return Vec::new();
            }
            _ => {}
        }
    }
    match state.active_screen {
        Screen::Tools => match key.code {
            KeyCode::Esc if state.page_focus == crate::layout::SplitFocus::Detail => {
                state.page_focus = crate::layout::SplitFocus::Primary;
            }
            KeyCode::Esc => return back(state),
            KeyCode::Enter if state.page_focus == crate::layout::SplitFocus::Primary => {
                state.page_focus = crate::layout::SplitFocus::Detail;
            }
            KeyCode::Up | KeyCode::Char('k') => {
                move_list_cursor(state, -1);
                state.page_scroll = 0;
            }
            KeyCode::Down | KeyCode::Char('j') => {
                move_list_cursor(state, 1);
                state.page_scroll = 0;
            }
            KeyCode::PageUp => {
                move_list_cursor(state, -10);
                state.page_scroll = 0;
            }
            KeyCode::PageDown => {
                move_list_cursor(state, 10);
                state.page_scroll = 0;
            }
            KeyCode::Tab | KeyCode::Char('f') => {
                state.tools_screen.cycle_filter();
                state.page_scroll = 0;
            }
            _ => {}
        },
        Screen::Diff => match key.code {
            KeyCode::Esc if state.page_focus == crate::layout::SplitFocus::Detail => {
                state.page_focus = crate::layout::SplitFocus::Primary;
            }
            KeyCode::Esc => return back(state),
            KeyCode::Enter if state.page_focus == crate::layout::SplitFocus::Primary => {
                state.page_focus = crate::layout::SplitFocus::Detail;
            }
            KeyCode::Up | KeyCode::Char('k') => {
                move_list_cursor(state, -1);
                state.page_scroll = 0;
            }
            KeyCode::Down | KeyCode::Char('j') => {
                move_list_cursor(state, 1);
                state.page_scroll = 0;
            }
            KeyCode::PageUp => {
                move_list_cursor(state, -10);
                state.page_scroll = 0;
            }
            KeyCode::PageDown => {
                move_list_cursor(state, 10);
                state.page_scroll = 0;
            }
            _ => {}
        },
        Screen::Sessions => {
            match key.code {
                KeyCode::Esc => return back(state),
                KeyCode::Up | KeyCode::Char('k') => move_list_cursor(state, -1),
                KeyCode::Down | KeyCode::Char('j') => move_list_cursor(state, 1),
                KeyCode::Enter => {
                    if let Some(s) = state.sessions.get(state.sessions_selected) {
                        let id = s.id.clone();
                        let requester_session_id = state.session_id.clone();
                        close_screen(state);
                        return vec![Effect::Send(ClientCommand::OpenSessionFor {
                            requester_session_id,
                            session_id: id,
                        })];
                    }
                }
                KeyCode::Char('d') => {
                    // Deleting a session cannot be undone and the runtime keeps
                    // no backup, so `d` only opens the confirmation. The actual
                    // delete is sent from the confirm overlay's explicit choice.
                    if state.sessions.get(state.sessions_selected).is_some() {
                        super::overlay_keys::open_session_delete_confirm(
                            state,
                            state.sessions_selected,
                        );
                    }
                }
                KeyCode::Char('t') => {
                    if let Some(s) = state.sessions.get(state.sessions_selected) {
                        return open_trace(
                            state,
                            Some(s.id.as_str().to_string()),
                            Screen::Sessions,
                        );
                    }
                }
                // Archive is reversible and never deletes the transcript, so
                // it is a single key rather than a confirmation.
                KeyCode::Char('a') => {
                    if let Some(s) = state.sessions.get(state.sessions_selected)
                        && !s.archived
                    {
                        // The archive command's SessionList event is runtime-
                        // global, but this client listens to its own session
                        // stream. Request the authoritative list after the
                        // mutation so the page cannot keep showing a stale row.
                        return vec![
                            Effect::Send(ClientCommand::ArchiveSession {
                                session_id: s.id.clone(),
                            }),
                            Effect::Send(ClientCommand::RequestSessionListFor {
                                requester_session_id: state.session_id.clone(),
                            }),
                        ];
                    }
                }
                KeyCode::Char('u') => {
                    if let Some(s) = state.sessions.get(state.sessions_selected)
                        && s.archived
                    {
                        return vec![
                            Effect::Send(ClientCommand::UnarchiveSession {
                                session_id: s.id.clone(),
                            }),
                            Effect::Send(ClientCommand::RequestSessionListFor {
                                requester_session_id: state.session_id.clone(),
                            }),
                        ];
                    }
                }
                KeyCode::Char('f') => {
                    state.sessions_filter = state.sessions_filter.cycle();
                    super::runtime_apply::refilter_sessions(state);
                    let label = state.sessions_filter.label(state.t());
                    let message = state.t().sessions_filter_label.replacen("{}", label, 1);
                    state.notification = Some(Notification {
                        level: NotificationLevel::Info,
                        message,
                    });
                }
                _ => {}
            }
        }
        Screen::ForeignSessions => match key.code {
            KeyCode::Esc => return back(state),
            KeyCode::Up | KeyCode::Char('k') => crate::foreign_session::move_selection(state, -1),
            KeyCode::Down | KeyCode::Char('j') => crate::foreign_session::move_selection(state, 1),
            KeyCode::Enter => return crate::foreign_session::import_selected(state),
            _ => {}
        },
        Screen::Output => return super::output_screen_key(state, &key),
        // The page owns every key: query editing, tab switch, selection and
        // the jump. Nothing here reaches the composer or the runtime.
        Screen::Find => return crate::find::handle_key(state, &key),
        Screen::Activity => match key.code {
            KeyCode::Esc => return back(state),
            // `x` stops exactly the open activity; its parent turn keeps
            // running. Esc backs out without stopping anything. Both cases go
            // through the runtime's own cancellation path — never a PID.
            KeyCode::Char('x') | KeyCode::Char('X') => match &state.activity_open {
                Some(crate::activity::ActivityId::Child(id))
                    if state.team.children.iter().any(|child| {
                        child.id == *id
                            && matches!(
                                child.status,
                                crate::multi_agent::ChildStatus::Running
                                    | crate::multi_agent::ChildStatus::Waiting
                            )
                    }) =>
                {
                    return vec![Effect::Send(
                        leveler_client_protocol::ClientCommand::CancelChild {
                            session_id: state.session_id.clone(),
                            child_id: id.clone(),
                        },
                    )];
                }
                Some(crate::activity::ActivityId::Background(task_id)) => {
                    return cancel_background_task(state, task_id);
                }
                _ => {}
            },
            // Follow the newest output until the user scrolls back; reaching
            // the bottom resumes. Home/End and g/G jump to the ends.
            KeyCode::Up | KeyCode::Char('k') => crate::activity::scroll_lines(state, -1),
            KeyCode::Down | KeyCode::Char('j') => crate::activity::scroll_lines(state, 1),
            KeyCode::PageUp => crate::activity::scroll_page(state, -1),
            KeyCode::PageDown => crate::activity::scroll_page(state, 1),
            KeyCode::Home | KeyCode::Char('g') => crate::activity::to_top(state),
            KeyCode::End | KeyCode::Char('G') => crate::activity::to_bottom(state),
            _ => {}
        },
        Screen::Team => match key.code {
            KeyCode::Esc if state.page_focus == crate::layout::SplitFocus::Detail => {
                state.page_focus = crate::layout::SplitFocus::Primary;
            }
            KeyCode::Esc => return back(state),
            KeyCode::Tab | KeyCode::BackTab => {
                state.page_focus = match state.page_focus {
                    crate::layout::SplitFocus::Primary => crate::layout::SplitFocus::Detail,
                    crate::layout::SplitFocus::Detail => crate::layout::SplitFocus::Primary,
                };
            }
            KeyCode::Up | KeyCode::Char('k') => {
                crate::multi_agent::select_team_delta(state, -1);
                state.page_focus = crate::layout::SplitFocus::Primary;
                state.page_scroll = 0;
            }
            KeyCode::Down | KeyCode::Char('j') => {
                crate::multi_agent::select_team_delta(state, 1);
                state.page_focus = crate::layout::SplitFocus::Primary;
                state.page_scroll = 0;
            }
            KeyCode::PageUp => {
                crate::multi_agent::select_team_delta(state, -10);
                state.page_focus = crate::layout::SplitFocus::Primary;
                state.page_scroll = 0;
            }
            KeyCode::PageDown => {
                crate::multi_agent::select_team_delta(state, 10);
                state.page_focus = crate::layout::SplitFocus::Primary;
                state.page_scroll = 0;
            }
            KeyCode::Enter => open_selected_child(state),
            // `x` stops exactly the selected running child, through the
            // runtime's own cancellation — never a PID.
            KeyCode::Char('x') | KeyCode::Char('X') => {
                if let Some(command) = selected_child_cancel(state) {
                    return vec![Effect::Send(command)];
                }
            }
            _ => {}
        },
        Screen::ActivityList => {
            use crate::activity::BackgroundPane;
            match key.code {
                KeyCode::Esc => return back(state),
                KeyCode::Tab | KeyCode::BackTab => crate::activity::toggle_background_focus(state),
                KeyCode::Up | KeyCode::Char('k') => match state.background_list_focus {
                    BackgroundPane::List => crate::activity::move_list_selection(state, -1),
                    BackgroundPane::Output => crate::activity::scroll_selected_output(state, -1),
                },
                KeyCode::Down | KeyCode::Char('j') => match state.background_list_focus {
                    BackgroundPane::List => crate::activity::move_list_selection(state, 1),
                    BackgroundPane::Output => crate::activity::scroll_selected_output(state, 1),
                },
                KeyCode::PageUp => crate::activity::page_selected_output(state, -1),
                KeyCode::PageDown => crate::activity::page_selected_output(state, 1),
                KeyCode::Home | KeyCode::Char('g') => crate::activity::top_selected_output(state),
                KeyCode::End | KeyCode::Char('G') => crate::activity::bottom_selected_output(state),
                // Enter takes the user into the selected task's log; Tab moves
                // back. The page never leaves this screen on its own.
                KeyCode::Enter => crate::activity::focus_background_output(state),
                // `x` stops exactly the selected running task, through the
                // runtime's own cancellation path. A terminal row advertises
                // nothing to stop.
                KeyCode::Char('x') | KeyCode::Char('X') => {
                    let Some(task_id) = crate::activity::selected_list_task(state) else {
                        return Vec::new();
                    };
                    return cancel_background_task(state, &task_id);
                }
                _ => {}
            }
        }
        Screen::Issue => match key.code {
            // One level per press: an open row collapses first, and only the
            // next Esc leaves the page.
            KeyCode::Esc => return back(state),
            KeyCode::Up | KeyCode::Char('k') => crate::issue::move_selection(state, -1),
            KeyCode::Down | KeyCode::Char('j') => crate::issue::move_selection(state, 1),
            // Enter is the same interaction as clicking the row: select and
            // expand/collapse in place.
            KeyCode::Enter => crate::issue::toggle_expanded(state),
            // `←` collapses the open row — the same one-level pair the
            // header's `←` glyph and Esc run.
            KeyCode::Left => {
                crate::issue::collapse_selected(state);
            }
            _ => {
                scroll_screen_key(state, &key, false);
            }
        },
        Screen::Plan => match key.code {
            // Enter is explicit implementation authorization ONLY in the
            // explicit Plan mode. Opening or confirming a plan in Chat/Goal is
            // inert: those modes plan autonomously and never require this
            // confirmation. It never creates a Goal; `/goal` or the mode
            // picker is the separate explicit Goal choice.
            KeyCode::Enter if !state.is_busy() && state.collaboration == "plan" => {
                if let Some(content) = plan_confirmation_text(state) {
                    return vec![Effect::Send(ClientCommand::ConfirmPlan {
                        session_id: state.session_id.clone(),
                        content,
                    })];
                }
            }
            KeyCode::Esc => return back(state),
            _ => {
                scroll_screen_key(state, &key, true);
            }
        },
        Screen::Review => {
            if key.code == KeyCode::Esc {
                return back(state);
            } else {
                scroll_screen_key(state, &key, true);
            }
        }
        Screen::Goal => {
            if key.code == KeyCode::Esc {
                return back(state);
            } else {
                scroll_screen_key(state, &key, true);
            }
        }
        Screen::Help => {
            // Esc is one level: the detail page returns to the list, and the
            // list returns to the conversation.
            if key.code == KeyCode::Esc && state.help.detail.is_none() {
                return back(state);
            }
            let page = page_size(state);
            let t = state.t();
            state.help.handle_key(key, t, page);
        }
        // Both pages own every key while active: they keep their own
        // selection, filter and detail state.
        Screen::Doctor => return crate::doctor::handle_key(state, key),
        Screen::Mcp => return crate::mcp::handle_key(state, key),
        Screen::Settings => return crate::settings::handle_key(state, key),
        Screen::Trust => return crate::trust::handle_key(state, key),
        Screen::Skills => return crate::skills::handle_key(state, key),
        Screen::Tasks => return crate::tasks::handle_key(state, key),
        Screen::Trace => {
            use crate::observability::TraceTab;
            match key.code {
                KeyCode::Esc if state.page_focus == crate::layout::SplitFocus::Detail => {
                    state.page_focus = crate::layout::SplitFocus::Primary;
                    state.trace.inspect = false;
                }
                KeyCode::Esc if state.trace.inspect => state.trace.inspect = false,
                KeyCode::Esc => return back(state),
                KeyCode::Left | KeyCode::BackTab => {
                    state.trace.tab = state.trace.tab.prev();
                    state.screen_scroll = 0;
                    state.page_focus = crate::layout::SplitFocus::Primary;
                    state.page_scroll = 0;
                }
                KeyCode::Right | KeyCode::Tab => {
                    state.trace.tab = state.trace.tab.next();
                    state.screen_scroll = 0;
                    state.page_focus = crate::layout::SplitFocus::Primary;
                    state.page_scroll = 0;
                }
                KeyCode::Char(c) if TraceTab::from_digit(c).is_some() => {
                    state.trace.tab = TraceTab::from_digit(c).unwrap();
                    state.screen_scroll = 0;
                    state.page_focus = crate::layout::SplitFocus::Primary;
                    state.page_scroll = 0;
                }
                KeyCode::Up | KeyCode::Char('k') => {
                    state.trace.move_sel(-1);
                    state.page_scroll = 0;
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    state.trace.move_sel(1);
                    state.page_scroll = 0;
                }
                KeyCode::PageUp => {
                    state.trace.move_sel(-10);
                    state.page_scroll = 0;
                }
                KeyCode::PageDown => {
                    state.trace.move_sel(10);
                    state.page_scroll = 0;
                }
                KeyCode::Enter => {
                    let opening = state.page_focus != crate::layout::SplitFocus::Detail;
                    state.page_focus = if opening {
                        crate::layout::SplitFocus::Detail
                    } else {
                        crate::layout::SplitFocus::Primary
                    };
                    state.trace.inspect = opening;
                    state.page_scroll = 0;
                    if opening && let Some(row) = state.trace.selected_row() {
                        let seq = row.sequence;
                        let sid = state
                            .trace
                            .loaded
                            .as_ref()
                            .map(|l| l.session.session_id.clone())
                            .unwrap_or_else(|| state.session_id.clone());
                        return vec![Effect::Send(crate::observability::issue_query(
                            &mut state.trace,
                            sid,
                            Some(seq),
                            20,
                            20,
                        ))];
                    }
                }
                KeyCode::Char('f') => {
                    state.trace.filter = state.trace.filter.next();
                    state.trace.clamp();
                }
                KeyCode::Char('r') => {
                    let sid = state
                        .trace
                        .loaded
                        .as_ref()
                        .map(|l| l.session.session_id.clone())
                        .unwrap_or_else(|| state.session_id.clone());
                    return vec![Effect::Send(crate::observability::issue_query(
                        &mut state.trace,
                        sid,
                        None,
                        0,
                        80,
                    ))];
                }
                _ => {
                    scroll_screen_key(state, &key, true);
                }
            }
        }
        Screen::Context => {
            use crate::screen::StatsSection;
            match key.code {
                KeyCode::Esc => return close_stats_effect(state),
                // `Tab`/`Shift+Tab` and `[`/`]` change the Usage range. None of
                // them is bound elsewhere on this page, so the page adds one
                // interaction without disturbing the navigation it already had.
                KeyCode::Tab | KeyCode::Char(']') => return cycle_usage_scope(state, true),
                // Shift+Tab is the permission cycle everywhere (handled before
                // any page key), so backwards is `[`, not a stolen chord.
                KeyCode::Char('[') => return cycle_usage_scope(state, false),
                // The cursor belongs to the Context breakdown. In the Usage
                // section the arrow keys scroll the document instead, because
                // that section has no selectable rows.
                KeyCode::Up | KeyCode::Char('k') => match state.stats_section {
                    StatsSection::Context => crate::context::move_sel(&mut state.context, -1),
                    StatsSection::Usage => {
                        state.screen_scroll = state.screen_scroll.saturating_sub(1)
                    }
                },
                KeyCode::Down | KeyCode::Char('j') => match state.stats_section {
                    StatsSection::Context => crate::context::move_sel(&mut state.context, 1),
                    StatsSection::Usage => {
                        state.screen_scroll = state.screen_scroll.saturating_add(1)
                    }
                },
                KeyCode::Enter => crate::context::toggle_selected(&mut state.context),
                _ => {
                    scroll_screen_key(state, &key, true);
                }
            }
        }
        Screen::Schedules => return crate::schedules::handle_key(state, &key),
        Screen::Bots => return crate::bots::handle_key(state, &key),
        Screen::BotTasks => return crate::bot_work::handle_tasks_key(state, &key),
        Screen::BotWorkers => return crate::bot_work::handle_workers_key(state, &key),
        Screen::BotAutomations => return crate::bot_automation::handle_key(state, &key),
        Screen::PendingSteer => return crate::pending_steer::key(state, key).unwrap_or_default(),
        Screen::Memory => return crate::memory::handle_key(state, &key),
        Screen::Clean => match key.code {
            // Esc leaves the page. It never cancels foreground Agent work, and
            // a cleanup already running keeps running: the page owns no work
            // lifecycle, only a view over the host's plan.
            KeyCode::Esc => return back(state),
            KeyCode::Up | KeyCode::Char('k') => state.clean.move_selection(-1),
            KeyCode::Down | KeyCode::Char('j') => state.clean.move_selection(1),
            KeyCode::Enter => match state.clean.selected_action() {
                Some(crate::clean::CleanAction::CleanSafe) => {
                    state.clean.begin_clean();
                    return vec![Effect::RunCleanSafe];
                }
                Some(crate::clean::CleanAction::Details) => {
                    state.clean.details = !state.clean.details;
                    state.clean.selected = 0;
                }
                Some(crate::clean::CleanAction::Close) => close_screen(state),
                None => {}
            },
            _ => {
                scroll_screen_key(state, &key, true);
            }
        },
        Screen::Conversation => {}
    }
    Vec::new()
}

/// One level back — the single rule Esc and the header's `←` glyph share.
///
/// Each page owns exactly one level of "back" and the pages chain through the
/// opener's [`crate::state::AppState::detail_return`], never by each page
/// hardcoding its parent: a detail opened from the issue page returns there,
/// a detail opened from the jobs list returns to the list. A future detail
/// page inherits the rule by publishing its `←` hit and reading the same
/// field — there is no second navigation system.
pub(crate) fn back(state: &mut AppState) -> Vec<Effect> {
    match state.active_screen {
        // An open issue row is the page's innermost level; the detail page
        // returns to whatever opened it.
        Screen::Issue => {
            if !crate::issue::collapse_selected(state) {
                close_screen(state);
            }
        }
        Screen::Activity => crate::activity::close(state),
        Screen::Output => {
            // The page owns no live process; leaving it only drops its
            // windowed projection and any outstanding index request.
            state.output_view = None;
            close_screen(state);
        }
        // Leaving Find cancels any scan still running and restores the
        // conversation focus the page was opened from.
        Screen::Find => crate::find::close(state),
        Screen::ActivityList => {
            // Two levels of back: leave the log first, then the page.
            if state.background_list_focus == crate::activity::BackgroundPane::Output {
                crate::activity::focus_background_list(state);
            } else {
                crate::activity::close_background_list(state);
            }
        }
        // The Context & Usage page drops the queries it owned on the way out.
        Screen::Context => close_stats(state),
        // The schedule page's back is one level, not always the whole page:
        // form → detail → list → conversation, the same rule Esc follows.
        Screen::Schedules => crate::schedules::back(state),
        Screen::Bots => crate::bots::back(state),
        // Both pages drop their in-flight query on the way out, so a late
        // answer is not attributed to a later visit. Their inner levels are the
        // same ones Esc leaves: detail/form first, then the page.
        Screen::Tasks => {
            if !crate::tasks::back(state) {
                crate::tasks::close(state);
            }
        }
        Screen::Doctor => crate::doctor::close(state),
        Screen::Mcp => {
            if !crate::mcp::back(state) {
                crate::mcp::close(state);
            }
        }
        Screen::Settings => crate::settings::close(state),
        Screen::Trust => {
            crate::trust::back(state);
        }
        Screen::Skills => {
            crate::skills::back(state);
        }
        Screen::Help => {
            if state.help.detail.is_some() {
                state.help.detail = None;
                state.help.detail_scroll = 0;
            } else {
                close_screen(state);
            }
        }
        Screen::Memory => crate::memory::back(state),
        // The child list clears its own selection on the way out.
        Screen::Team => close_team(state),
        // The trace page's inspect panel is its inner level, exactly as Esc
        // treats it.
        Screen::Trace => {
            if state.trace.inspect {
                state.trace.inspect = false;
            } else {
                close_to_opener(state);
            }
        }
        _ => close_to_opener(state),
    }
    Vec::new()
}

/// Leave a secondary page for the screen that opened it, or the conversation
/// when it was opened from there.
fn close_to_opener(state: &mut AppState) {
    state.plan_detail_item = None;
    match state.detail_return.take() {
        Some(parent) => {
            state.active_screen = parent;
            state.screen_scroll = 0;
        }
        None => close_screen(state),
    }
}

/// Keyboard and mouse share the same live-state check and runtime command.
/// Sending the intent never manufactures a terminal state in the client.
pub(super) fn cancel_background_task(state: &AppState, task_id: &str) -> Vec<Effect> {
    if !state
        .background_task_labels
        .get(task_id)
        .is_some_and(|task| task.is_running())
    {
        return Vec::new();
    }
    vec![Effect::Send(ClientCommand::CancelBackgroundTask {
        session_id: state.session_id.clone(),
        task_id: task_id.to_string(),
    })]
}

/// Open the Issue page with its first active issue selected.
///
/// Closing the page clears nothing: a failed turn and a version mismatch are
/// cleared only by their own facts (a later turn, a matching build).
pub(super) fn open_issue_screen(state: &mut AppState) {
    if crate::issue::issue_summary(state).is_empty() {
        return;
    }
    crate::issue::ensure_selection(state);
    state.active_screen = crate::screen::Screen::Issue;
    state.screen_scroll = 0;
    // Forget where the cursor sat on the previous visit, so the first frame
    // follows it: reopening the page on a row below the fold must show it.
    state.issue_selected_line = None;
}

/// Open the report page for a settled review card. A running review has no
/// report yet; that is stated rather than showing an empty page.
pub(super) fn open_review_report(state: &mut AppState, review_id: &str) -> Vec<Effect> {
    let Some(block) = state.transcript.review(review_id) else {
        return Vec::new();
    };
    if !block.summary.status.settled() {
        state.notification = Some(crate::state::Notification {
            level: leveler_client_protocol::NotificationLevel::Info,
            message: state.t().review.running.to_string(),
        });
        return Vec::new();
    }
    let query_id = CommandId::generate();
    state.review_query = Some(query_id.clone());
    vec![Effect::Send(ClientCommand::QueryReviewReport {
        session_id: state.session_id.clone(),
        review_id: review_id.to_string(),
        query_id: Some(query_id),
    })]
}

pub(super) fn open_plan_screen(state: &mut AppState) {
    if crate::workbench::open_plan(state).is_some() {
        state.plan_detail_item = None;
        state.active_screen = Screen::Plan;
        state.screen_scroll = 0;
    }
}

/// Open the Plan Detail page on one historical transcript plan. The item
/// index names the existing transcript record; no plan data is duplicated.
pub(super) fn open_historical_plan_screen(state: &mut AppState, item: usize) {
    if matches!(
        state.transcript.items().get(item),
        Some(crate::transcript::TranscriptItem::Plan(_))
    ) {
        state.plan_detail_item = Some(item);
        state.active_screen = Screen::Plan;
        state.screen_scroll = 0;
    }
}

/// The plan body a user confirms from the Plan page.
///
/// The newest declared plan is the proposal; this does not infer a plan from
/// model prose. `None` means there is nothing to confirm. Viewing a historical
/// plan never confirms the newer hidden proposal.
pub(super) fn plan_confirmation_text(state: &AppState) -> Option<String> {
    if state.plan_detail_item.is_some() {
        return None;
    }
    let plan = state.plan.as_ref().or_else(|| {
        state
            .transcript
            .items()
            .iter()
            .rev()
            .find_map(|item| match item {
                crate::transcript::TranscriptItem::Plan(plan) => Some(plan),
                _ => None,
            })
    })?;
    if plan.steps.is_empty() {
        return None;
    }
    let mut body = String::new();
    for step in &plan.steps {
        body.push_str(&format!("{}. {}\n", step.index, step.description));
    }
    Some(body.trim_end().to_string())
}

pub(super) fn open_goal_screen(state: &mut AppState) {
    if crate::active_goal::has_visible_goal(state) {
        state.active_screen = Screen::Goal;
        state.screen_scroll = 0;
    }
}

/// Return to the conversation, dropping the view's scroll offset.
/// Open the Team page with the first child selected, so Enter has a subject.
pub(super) fn open_team(state: &mut AppState) -> Vec<Effect> {
    state.active_screen = crate::screen::Screen::Team;
    state.team_selected = state.team.children.first().map(|child| child.id.clone());
    Vec::new()
}

/// Leave the Team page without cancelling anything.
fn close_team(state: &mut AppState) {
    state.active_screen = crate::screen::Screen::Conversation;
    state.team_selected = None;
    state.screen_rows.clear();
}

/// The child the Team page has selected, if it still exists.
fn selected_child(state: &AppState) -> Option<&crate::multi_agent::ChildAgentView> {
    state
        .team_selected
        .as_deref()
        .and_then(|id| state.team.children.iter().find(|child| child.id == id))
}

/// Open the selected child's Activity detail. Enter is observational: the work
/// keeps running and Esc comes back.
/// Open the selected child's Activity detail. Enter is observational: the work
/// keeps running and Esc comes back — to the Team page that opened it.
fn open_selected_child(state: &mut AppState) {
    let Some(id) = selected_child(state).map(|child| child.id.clone()) else {
        return;
    };
    state.activity_open = Some(crate::activity::ActivityId::Child(id));
    state.detail_return = Some(Screen::Team);
    state.active_screen = crate::screen::Screen::Activity;
}

/// Ask the runtime to stop the selected child, when it is still running.
fn selected_child_cancel(state: &AppState) -> Option<leveler_client_protocol::ClientCommand> {
    let child = selected_child(state)?;
    if !matches!(
        child.status,
        crate::multi_agent::ChildStatus::Running | crate::multi_agent::ChildStatus::Waiting
    ) {
        return None;
    }
    Some(leveler_client_protocol::ClientCommand::CancelChild {
        session_id: state.session_id.clone(),
        child_id: child.id.clone(),
    })
}

fn close_screen(state: &mut AppState) {
    state.active_screen = Screen::Conversation;
    state.screen_scroll = 0;
    state.plan_detail_item = None;
    // Leaving a live read-only page ends the queries it owned: an answer that
    // arrives after the reader left must not be applied to a page nobody is
    // looking at, and must not leave the next open stuck in "loading".
    state.trace.track.reset();
    state.context.track.reset();
    state.usage.track.reset();
    state.stats_reveal = None;
}

/// Toggle a screen on/off (returns to the conversation if already active).
pub(super) fn toggle_screen(state: &mut AppState, screen: Screen) -> Vec<Effect> {
    state.screen_scroll = 0;
    state.active_screen = if state.active_screen == screen {
        Screen::Conversation
    } else {
        screen
    };
    Vec::new()
}

/// Open the Diff screen and request a fresh diff (with patches) from the runtime.
pub(super) fn open_diff_screen(state: &mut AppState) -> Vec<Effect> {
    if state.active_screen == Screen::Diff {
        state.active_screen = Screen::Conversation;
        return Vec::new();
    }
    state.active_screen = Screen::Diff;
    state.diff_selected = 0;
    if !state.runtime_connected {
        state.diff = None;
        state.diff_pending = false;
        state.diff_error = Some(state.t().connection_lost.to_string());
        return Vec::new();
    }
    // The previous diff may belong to another moment; do not show it as the
    // answer while the fresh one is computed.
    state.diff = None;
    state.diff_error = None;
    state.diff_pending = true;
    let query_id = leveler_client_protocol::CommandId::generate();
    state.diff_query = Some(query_id.clone());
    vec![Effect::Send(ClientCommand::RequestDiff {
        session_id: state.session_id.clone(),
        query_id: Some(query_id),
    })]
}

/// Open the observatory for `session_id` (current session when `None`).
///
/// `opener` is the page the observatory was opened FROM — the sessions list
/// when a row's `t` opened it, [`Screen::Conversation`] when a slash command
/// did. It becomes the page's back target, so Esc returns to the list rather
/// than skipping it.
pub(super) fn open_trace(
    state: &mut AppState,
    session_id: Option<String>,
    opener: Screen,
) -> Vec<Effect> {
    let session_id = session_id
        .map(leveler_client_protocol::SessionId::new)
        .unwrap_or_else(|| state.session_id.clone());
    state.active_screen = Screen::Trace;
    state.detail_return = (opener != Screen::Conversation).then_some(opener);
    state.screen_scroll = 0;
    state.trace.inspect = false;
    state.trace.selected = 0;
    state.trace.error = None;
    if !state.runtime_connected {
        state.trace.error = Some(state.t().connection_lost.to_string());
        return Vec::new();
    }
    vec![Effect::Send(crate::observability::issue_query(
        &mut state.trace,
        session_id,
        None,
        0,
        80,
    ))]
}

/// Open the Context & Usage page at `section`.
///
/// `/context` and `/usage` are two entry points into ONE page: the Context
/// section (what the next request is made of) and the Usage section (what the
/// session spent). Neither has a body of its own, so a change to either can
/// never make the two commands drift apart.
///
/// Opening is always "show this page at this section"; Esc is the one way out.
/// The page owns the keyboard while it is up, so a second command can only be
/// typed after leaving it — a toggle on the same section would be unreachable.
///
/// Both queries are read-only and are issued here rather than by a turn: no
/// model request, no queue, and both answer while the agent is running.
pub(crate) fn open_stats(
    state: &mut AppState,
    section: crate::screen::StatsSection,
) -> Vec<Effect> {
    state.active_screen = Screen::Context;
    state.stats_section = section;
    state.stats_reveal = Some(section);
    state.screen_scroll = 0;
    state.context.selected = 0;
    state.stats_error = None;
    if !state.runtime_connected {
        state.stats_error = Some(state.t().connection_lost.to_string());
        return Vec::new();
    }
    // One page, two sections: BOTH are asked for, whichever section the entry
    // point reveals. Opening `/context` must not leave the Usage section
    // pretending to wait for an answer nobody requested.
    vec![
        Effect::Send(crate::context::issue_query(state)),
        Effect::Send(crate::usage::query(state)),
    ]
}

/// Esc handler for the page: leave it and forget the queries it owned.
fn close_stats_effect(state: &mut AppState) -> Vec<Effect> {
    close_stats(state);
    Vec::new()
}

/// Leave the page. The queries it owns stop being owed answers.
pub(super) fn close_stats(state: &mut AppState) {
    state.active_screen = Screen::Conversation;
    state.screen_scroll = 0;
    state.stats_reveal = None;
    state.context.track.reset();
    state.usage.track.reset();
}

/// Switch the Usage section's range and ask for the report for it.
pub(super) fn cycle_usage_scope(state: &mut AppState, forward: bool) -> Vec<Effect> {
    state.usage.cycle_scope(forward);
    state.stats_section = crate::screen::StatsSection::Usage;
    state.stats_reveal = Some(crate::screen::StatsSection::Usage);
    vec![Effect::Send(crate::usage::query(state))]
}

/// Open `/clean` and start a fresh scan. The scan runs off-thread in the event
/// loop; this only enters the page and asks for it.
pub(super) fn open_clean(state: &mut AppState) -> Vec<Effect> {
    state.active_screen = Screen::Clean;
    state.screen_scroll = 0;
    state.clean.begin_scan();
    vec![Effect::StartCleanScan]
}

/// Open the Sessions screen and refresh the list (spec §52).
pub(super) fn open_sessions_screen(state: &mut AppState) -> Vec<Effect> {
    if state.active_screen == Screen::Sessions {
        state.active_screen = Screen::Conversation;
        return Vec::new();
    }
    state.active_screen = Screen::Sessions;
    state.sessions_selected = 0;
    if !state.runtime_connected {
        state.sessions_loading = false;
        state.sessions_error = Some(state.t().connection_lost.to_string());
        return Vec::new();
    }
    state.sessions_loading = true;
    state.sessions_known = true;
    state.sessions_error = None;
    vec![Effect::Send(ClientCommand::RequestSessionListFor {
        requester_session_id: state.session_id.clone(),
    })]
}

#[cfg(test)]
mod sessions_view_tests {
    use super::*;
    use crossterm::event::KeyModifiers;
    use leveler_client_protocol::{SessionId, UiSessionSummary};

    use crate::state::Boot;
    use crate::theme::Theme;

    fn state(archived: bool) -> AppState {
        let mut state = AppState::new(
            Theme::no_color(),
            Boot {
                session_id: SessionId::new("s1"),
                user: "u".into(),
                version: "0.1.0".into(),
                show_welcome: false,
                draft_path: None,
                history_path: None,
                context_window: 200_000,
                locale: crate::i18n::Locale::En,
                untrusted_config: Vec::new(),
                model_notice: None,
                thinking: None,
            },
        );
        let row = serde_json::from_value::<UiSessionSummary>(serde_json::json!({
            "id": "s1",
            "goal": "g",
            "status": "created",
            "model": "mock/m",
            "updated_at": "2026-01-01T00:00:00Z",
            "archived": archived
        }))
        .expect("session summary");
        state.all_sessions = vec![row.clone()];
        state.sessions = vec![row];
        state.sessions_selected = 0;
        state.active_screen = Screen::Sessions;
        state
    }

    fn key(ch: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE)
    }

    #[test]
    fn u_sends_unarchive_for_the_selected_archived_row() {
        let mut state = state(true);
        let effects = handle_screen_key(&mut state, key('u'));
        match effects.as_slice() {
            [
                Effect::Send(ClientCommand::UnarchiveSession { session_id }),
                Effect::Send(ClientCommand::RequestSessionListFor { .. }),
            ] => {
                assert_eq!(session_id.as_str(), "s1");
            }
            other => panic!("expected UnarchiveSession + list refresh, got {other:?}"),
        }
    }

    #[test]
    fn a_sends_archive_for_an_active_row() {
        let mut state = state(false);
        let effects = handle_screen_key(&mut state, key('a'));
        match effects.as_slice() {
            [
                Effect::Send(ClientCommand::ArchiveSession { session_id }),
                Effect::Send(ClientCommand::RequestSessionListFor { .. }),
            ] => {
                assert_eq!(session_id.as_str(), "s1");
            }
            other => panic!("expected ArchiveSession + list refresh, got {other:?}"),
        }
    }

    #[test]
    fn archive_keys_do_nothing_in_the_opposite_state() {
        let mut archived = state(true);
        assert!(handle_screen_key(&mut archived, key('a')).is_empty());
        let mut active = state(false);
        assert!(handle_screen_key(&mut active, key('u')).is_empty());
    }
}
