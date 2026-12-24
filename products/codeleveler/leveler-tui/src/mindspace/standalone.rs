//! Standalone terminal host. Only the shared knowledge page can produce effects
//! here — no chat snapshot, conversation history or session teardown.
use std::{io, sync::Arc};

use crossterm::event::{KeyEventKind, MouseButton, MouseEventKind};
use crossterm::{execute, terminal::EnterAlternateScreen};
use leveler_client_protocol::{InteractiveRuntimeClient, SessionId, mindspace::WORKSPACE_CHANNEL};
use ratatui::{Terminal, backend::CrosstermBackend};
use tokio::sync::{broadcast, mpsc};

use super::*;
use crate::{
    Boot, Locale, Theme, ThemeId, action::Action, input_guard::TerminalInput,
    terminal::TerminalGuard,
};

pub async fn run(
    client: Arc<dyn InteractiveRuntimeClient>,
    mut events: broadcast::Receiver<RuntimeEvent>,
    locale: Locale,
) -> io::Result<()> {
    let theme = crate::theme_config::load_theme_id().unwrap_or(ThemeId::DEFAULT);
    let mut state = AppState::new(
        Theme::resolve(theme, Theme::env_no_color()),
        Boot {
            session_id: SessionId::new(WORKSPACE_CHANNEL),
            user: String::new(),
            version: env!("CARGO_PKG_VERSION").into(),
            show_welcome: false,
            draft_path: None,
            history_path: None,
            context_window: 0,
            locale,
            untrusted_config: Vec::new(),
            model_notice: None,
            thinking: None,
        },
    );
    let (_guard, mut stdout) = TerminalGuard::enter()?;
    execute!(stdout, EnterAlternateScreen)?;
    let mut terminal = Terminal::new(CrosstermBackend::new(stdout))?;
    let mut input = TerminalInput::with_startup(Default::default());
    let (tx, mut stop) = mpsc::unbounded_channel();
    crate::run::spawn_termination_forwarder(tx);
    let mut tick = tokio::time::interval(Duration::from_millis(300));
    let mut jobs = tokio::task::JoinSet::new();
    let mut effects = open(&mut state);
    state.memory.fullscreen = true;
    while state.active_screen == Screen::Memory {
        for effect in effects.drain(..) {
            let Effect::Send(command) = effect else {
                return Err(io::Error::other("unexpected knowledge TUI effect"));
            };
            let client = Arc::clone(&client);
            jobs.spawn(async move { client.send(command).await });
        }
        terminal.draw(|frame| {
            let area = frame.area();
            state.size = (area.width, area.height);
            render_overlay(frame, area, &mut state);
        })?;
        tokio::select! {
            Some(()) = stop.recv() => break,
            Some(result) = jobs.join_next(), if !jobs.is_empty() => {
                result.map_err(io::Error::other)?.map_err(io::Error::other)?;
            }
            event = events.recv() => match event.map_err(io::Error::other)? {
                RuntimeEvent::RuntimeReconnected { .. } => {
                    if state.mindspace.action_query.is_some() {
                        return Err(io::Error::other(state.t().mindspace.action_unknown));
                    }
                    effects.extend(refresh(&mut state, Instant::now()));
                }
                RuntimeEvent::SessionResyncFailed {error, ..} => return Err(io::Error::other(error)),
                event => apply_runtime_event(&mut state, event),
            },
            event = input.next() => match event.transpose()? {
                None => break,
                Some(Action::Key(key)) if key.kind != KeyEventKind::Release => {
                    if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
                        break;
                    }
                    effects.extend(handle_key(&mut state, &key));
                }
                Some(Action::Paste(text)) => { insert_text(&mut state, &text); }
                Some(Action::Mouse(mouse)) if state.mindspace.setup.is_none() => match mouse.kind {
                    MouseEventKind::ScrollUp => wheel(&mut state, -1),
                    MouseEventKind::ScrollDown => wheel(&mut state, 1),
                    MouseEventKind::Down(MouseButton::Left) => {
                        if let Some((_, key)) = state.screen_rows.iter().find(|(rect, _)| rect.contains((mouse.column, mouse.row).into())) {
                            let key = key.clone();
                            select_row(&mut state, &key);
                        }
                    }
                    _ => {}
                },
                _ => {}
            },
            _ = tick.tick() => {}
        }
        effects.extend(tail_queries(&mut state, Instant::now()));
    }
    Ok(())
}
