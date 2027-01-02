//! The reducer: `(AppState, Action) -> [Effect]`, pure over state.

use crossterm::event::{
    KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};

use leveler_client_protocol::{
    ClientCommand, CommandId, NotificationLevel, PermissionProfile, RuntimeEvent, RuntimeStatus,
};

use crate::action::{Action, Effect, EffectCompletion};
use crate::btw::SurfaceFocus;
use crate::conversation::interaction::{self, Hit};
use crate::conversation::reply_copy;
use crate::exit::{ExitContinueBlock, ExitImpact};
use crate::overlay::Overlay;
use crate::overlay::exit_confirm::{
    EXIT_OPTION_BACKGROUND, EXIT_OPTION_STAY, EXIT_OPTION_STOP, ExitConfirmOverlay,
};
use crate::overlay::selection::{SelectionModel, SelectionOption};
use crate::screen::Screen;
use crate::state::{AppState, Notification, PendingSubmission, WorkbenchFocus};

pub mod overlay_keys;
mod paste_file;
mod paste_image;
mod runtime_apply;
pub(crate) mod screen_nav;
mod shell;
mod shell_output;
mod submit;

use overlay_keys::handle_overlay_key;
use runtime_apply::apply_runtime;
use screen_nav::{
    handle_screen_key, open_diff_screen, open_sessions_screen, open_team, toggle_screen,
};
use submit::{
    complete_file_mention, complete_slash, drain_pending_input, request_file_candidates, submit,
    touch_slash_filter,
};

const QUIT_CONFIRM_MESSAGE: &str = "再按一次 Ctrl+C 退出";

/// Bring the staged images back into agreement with the tokens in the
/// composer, in the composer's order. The text the user edits is the record of
/// which images they meant and where; this keeps the list that is actually
/// sent saying the same thing.
pub(crate) fn reconcile_images(state: &mut AppState) {
    if state.pending_attachments.is_empty() && state.composer.image_token_count() == 0 {
        return;
    }
    let keep = state
        .composer
        .reconcile_image_tokens(state.pending_attachments.len());
    let staged = std::mem::take(&mut state.pending_attachments);
    state.pending_attachments = keep
        .into_iter()
        .filter_map(|index| staged.get(index).cloned())
        .collect();
}

fn insert_file_references(state: &mut AppState, text: &str) -> bool {
    let files = paste_file::pasted_files(text);
    if files.is_empty() {
        return false;
    }
    let mut from = 0;
    for file in files {
        state.composer.insert_str(&text[from..file.range.start]);
        state
            .composer
            .insert_file_reference(&text[file.range.clone()], &file.name);
        from = file.range.end;
    }
    state.composer.insert_str(&text[from..]);
    true
}

/// Fold an action into state, returning side effects for the event loop.
///
/// This is the single authority for every `AppState` transition, so it is also
/// where the 待发送 queue drains: after the action has been applied, one queued
/// item may be submitted when the runtime is ready for it. Keeping the drain
/// here (rather than in an event-loop callback or a `TurnCompleted` handler)
/// means no second path can observe the same ready state and submit the item
/// again.
pub fn reduce(state: &mut AppState, action: Action) -> Vec<Effect> {
    if state.terminal_lost {
        if let Action::EffectCompleted(done @ EffectCompletion::TerminalLostCleanupFinished(_)) =
            action
        {
            apply_effect_completion(state, done);
        }
        return Vec::new();
    }
    if state.update.is_some() {
        state.history_search = None;
    }
    if state.surface == SurfaceFocus::Main {
        state
            .composer
            .set_edit_attachments(&state.pending_attachments);
    } else {
        state.composer.set_edit_attachments(&[]);
    }
    let grouped = matches!(
        &action,
        Action::Paste(_) | Action::TextInput(_) | Action::EditorFinished(_)
    );
    if grouped {
        state.composer.begin_edit_group();
    }
    let busy_before = state.is_busy();
    let session_before = state.session_id.clone();
    let mut effects = reduce_action(state, action);
    if state.terminal_lost {
        return effects;
    }
    if grouped {
        state.composer.end_edit_group();
    }
    // Away-summary bookkeeping: the recap is for work that finished while
    // the user was not looking at the conversation. Staying on the
    // conversation view through a turn needs no separate recap request.
    if state.session_id != session_before {
        state.away_during_turn = false;
        state.recap_pending_until_visible = false;
        if busy_before {
            state.left_busy_session = Some(session_before);
        }
    } else if !busy_before && state.is_busy() {
        // A new turn owns the conversation again; an older unseen recap is
        // superseded.
        state.away_during_turn = false;
        state.recap_pending_until_visible = false;
    }
    if state.is_busy() && state.active_screen != Screen::Conversation {
        state.away_during_turn = true;
    }
    if state.recap_pending_until_visible
        && state.active_screen == Screen::Conversation
        && !state.is_busy()
    {
        state.recap_pending_until_visible = false;
        if let Some(effect) = crate::away_summary::pending_request(state) {
            effects.push(effect);
        }
    }
    crate::pending_steer::reconcile(state);
    if !effects.contains(&Effect::Quit)
        && let Some(advance) = drain_pending_input(state)
    {
        effects.push(advance);
    }
    effects
}

fn reduce_action(state: &mut AppState, action: Action) -> Vec<Effect> {
    // Do not admit another local input while an explicit exit settles this
    // session. Runtime events and cleanup completion remain responsive.
    if state.quit_pending
        && matches!(
            &action,
            Action::Key(_) | Action::Mouse(_) | Action::Paste(_) | Action::TextInput(_)
        )
    {
        return Vec::new();
    }
    if state.steer.edit.is_some()
        && state.overlay.is_none()
        && let Action::Paste(text) | Action::TextInput(text) = &action
    {
        state.composer.insert_paste(text);
        return Vec::new();
    }
    // Search owns all text, including terminal paste/burst events. A query
    // that resembles a file path must not stage an attachment behind it.
    if state.overlay.is_none()
        && state.surface == SurfaceFocus::Main
        && let Action::Paste(text) | Action::TextInput(text) = &action
    {
        if let Some(search) = state.history_search.as_mut() {
            search.query.push_str(text);
            search.selected = 0;
            return Vec::new();
        }
        // Bot forms own pasted text, never a string of shortcut keys or an
        // attachment for the conversation behind the form.
        match state.active_screen {
            Screen::Bots => {
                crate::bots::insert_text(state, text);
                return Vec::new();
            }
            Screen::BotTasks | Screen::BotWorkers => {
                crate::bot_work::insert_text(state, text);
                return Vec::new();
            }
            Screen::BotAutomations => {
                crate::bot_automation::insert_text(state, text);
                return Vec::new();
            }
            _ => {}
        }
        if state.active_screen == Screen::Memory && crate::mindspace::insert_text(state, text) {
            return Vec::new();
        }
        if state.active_screen == Screen::Help {
            state.help.query.push_str(text);
            state.help.selected = 0;
            return Vec::new();
        }
        if state.active_screen == Screen::Find {
            return crate::find::push_text(state, text);
        }
    }
    match action {
        Action::Runtime(event) => {
            // A live read-only page re-asks the runtime when a fact it shows
            // changed. The ask is COALESCED (see `query_track`): an event only
            // marks the page dirty, and the follow-up query is issued when the
            // answer in flight lands. That is what keeps a busy turn from
            // turning into a stream of concurrent database queries — and what
            // makes the answer the page is waiting for actually arrive.
            let trace_dirty = state.active_screen == Screen::Trace
                && crate::observability::should_refresh_trace(&event);
            // Snapshot-backed pages re-read their source on events that can
            // change it. Live projections (children, background tasks) need no
            // query; they are already in state.
            let tasks_refresh =
                state.active_screen == Screen::Tasks && crate::tasks::should_refresh(&event);
            let doctor_reload =
                state.active_screen == Screen::Doctor && crate::doctor::should_reload(&event);
            let mcp_reload =
                state.active_screen == Screen::Mcp && crate::mcp::should_reload(&event);
            let settings_reload =
                state.active_screen == Screen::Settings && crate::settings::should_reload(&event);
            let config_reload = match &event {
                RuntimeEvent::ConfigReloaded { outcome, error, .. } => {
                    Some((outcome.clone(), error.clone()))
                }
                _ => None,
            };
            let usage_dirty =
                state.active_screen == Screen::Context && crate::usage::should_refresh(&event);
            if trace_dirty {
                state.trace.track.mark_dirty();
            }
            if usage_dirty {
                state.usage.track.mark_dirty();
            }
            let was_viewing = state.active_screen == Screen::Conversation;
            let opened = matches!(event, RuntimeEvent::SessionOpened { .. });
            let session_updated = matches!(&event, RuntimeEvent::SessionUpdated { .. });
            let restored_history = matches!(
                &event,
                RuntimeEvent::SessionHistoryLoaded { query_id, session_id, .. }
                    if query_id.is_some()
                        && query_id == &state.history_query
                        && session_id == &state.session_id
            );
            let turn_ended = matches!(
                event,
                RuntimeEvent::TurnCompleted
                    | RuntimeEvent::TurnCompletedPartiallyUnverified { .. }
                    | RuntimeEvent::TurnCompletedWithWarnings { .. }
                    | RuntimeEvent::TurnAnswered
                    | RuntimeEvent::TurnPaused { .. }
                    | RuntimeEvent::TurnYielded { .. }
            );
            // Only semantic boundaries can auto-fold a Thought or regroup
            // exploration receipts. Deltas must not rebuild the projection.
            let fold_boundary = matches!(
                &event,
                RuntimeEvent::ReasoningCompleted { .. }
                    | RuntimeEvent::AssistantMessageStarted { .. }
                    | RuntimeEvent::ToolCallStarted { .. }
                    | RuntimeEvent::ToolCallCompleted { .. }
                    | RuntimeEvent::TurnCompleted
                    | RuntimeEvent::TurnCompletedPartiallyUnverified { .. }
                    | RuntimeEvent::TurnCompletedWithWarnings { .. }
                    | RuntimeEvent::TurnAnswered
                    | RuntimeEvent::TurnPaused { .. }
                    | RuntimeEvent::TurnYielded { .. }
                    | RuntimeEvent::TurnTruncated { .. }
                    | RuntimeEvent::TurnIncomplete { .. }
                    | RuntimeEvent::TurnBlocked { .. }
                    | RuntimeEvent::TurnFailed { .. }
                    | RuntimeEvent::TurnCancelled
                    | RuntimeEvent::TaskCancelled
            );
            let anchor = fold_boundary
                .then(|| interaction::reading_anchor(state))
                .flatten();
            // A runtime scope question and the TUI's "what is in this
            // workspace" question are the same question. Ask for the facts so
            // the picker can recommend a real object instead of a guess.
            let scope_query = matches!(
                &event,
                RuntimeEvent::ReviewScopeRequired { session_id, .. }
                    if session_id == &state.session_id
            )
            .then(CommandId::generate);
            apply_runtime(state, event);
            interaction::restore_reading_anchor(state, anchor);
            let mut effects = Vec::new();
            if let Some(query_id) = scope_query {
                state.review_scope_query = Some(query_id.clone());
                effects.push(Effect::Send(ClientCommand::QueryReviewScopes {
                    session_id: state.session_id.clone(),
                    query_id: Some(query_id),
                }));
            }
            if opened && state.active_screen == Screen::Tasks {
                crate::tasks::session_changed(state);
                effects.extend(crate::tasks::refresh(state));
            } else if tasks_refresh {
                effects.extend(crate::tasks::refresh(state));
            }
            if opened && state.active_screen == Screen::Doctor {
                effects.extend(crate::doctor::session_changed(state));
            } else if doctor_reload {
                effects.extend(crate::doctor::reload(state));
            }
            if restored_history {
                // The replay owns the transcript's order; the durable review
                // rows fill the cards the replay placed, and add any review
                // the replay window no longer carries. Asking here is what
                // makes the two answers converge on one card per review.
                let query_id = CommandId::generate();
                state.review_history_query = Some(query_id.clone());
                effects.push(Effect::Send(ClientCommand::ListReviews {
                    session_id: state.session_id.clone(),
                    query_id: Some(query_id),
                }));
            }
            if let Some((outcome, error)) = config_reload {
                crate::settings::observe_config_reloaded(state, &outcome, error.as_deref());
            }
            if opened && state.active_screen == Screen::Mcp {
                effects.extend(crate::mcp::session_changed(state));
            } else if mcp_reload {
                effects.extend(crate::mcp::reload(state));
            }
            if opened && state.active_screen == Screen::Settings {
                effects.extend(crate::settings::session_changed(state));
            } else if settings_reload {
                effects.extend(crate::settings::reload(state));
            }
            if opened
                && state
                    .transcript
                    .journal_inputs()
                    .iter()
                    .any(|row| row.state == crate::transcript::InputDelivery::Pending)
            {
                effects.push(Effect::Send(ClientCommand::ManageSteer {
                    session_id: state.session_id.clone(),
                    action: leveler_client_protocol::SteerAction::List,
                }));
            }
            // A reopened conversation shows its text from the snapshot at
            // once; what ran in it comes from the durable history.
            let history_requested = opened && !state.is_busy() && !state.transcript.is_empty();
            if history_requested {
                let query_id = CommandId::generate();
                state.history_query = Some(query_id.clone());
                effects.push(Effect::Send(ClientCommand::QuerySessionHistory {
                    session_id: state.session_id.clone(),
                    query_id: Some(query_id),
                }));
            }
            // Reviews are durable and independent of the turn log. When the
            // transcript is replayed, the review rows must land AFTER it: the
            // replay rebuilds the whole transcript, and a review response
            // that arrived first would be replaced by that rebuild. The
            // history answer chains the request below; without one, ask now.
            if opened && !history_requested {
                let query_id = CommandId::generate();
                state.review_history_query = Some(query_id.clone());
                effects.push(Effect::Send(ClientCommand::ListReviews {
                    session_id: state.session_id.clone(),
                    query_id: Some(query_id),
                }));
            }
            // Opening/resuming a session and changing a setting both make the
            // runtime's live accounting current (or, after a model switch or a
            // compaction, explicitly none). Ask for it so the compaction-axis
            // gauge and `/context` are right without waiting for the next turn.
            // The answer is the runtime's own snapshot; the client never
            // recomputes one.
            if opened || session_updated {
                effects.push(Effect::Send(crate::context::issue_query(state)));
            }
            // History owns the restored transcript; ask only after its matching
            // response, while the user has left this input window untouched.
            let bot_session = state.bot_identity().is_some();
            if restored_history
                && !bot_session
                && state.status == RuntimeStatus::Idle
                && state.active_screen == Screen::Conversation
                && state.prompt_suggestion_allowed
                && state.composer.is_empty()
                && state.pending_attachments.is_empty()
                && state.prompt_suggestion.is_none()
            {
                effects.push(Effect::Send(ClientCommand::RequestPromptSuggestion {
                    session_id: state.session_id.clone(),
                }));
            }
            let successful_turn = turn_ended
                && state
                    .transcript
                    .last_turn_end()
                    .is_some_and(|turn| terminal_allows_generated_recap(turn.status));
            if successful_turn
                && !bot_session
                && state.status == RuntimeStatus::Idle
                && state.active_screen == Screen::Conversation
                && state.composer.is_empty()
                && state.prompt_suggestion.is_none()
            {
                effects.push(Effect::Send(ClientCommand::RequestPromptSuggestion {
                    session_id: state.session_id.clone(),
                }));
            }
            // Away recap: a turn the user watched in the conversation view
            // needs no separate summary request; a turn that settled while the
            // user was on another screen or in another session (or after the
            // user left this conversation while it ran) owes one recap when
            // the conversation is visible and idle again. The recap is a
            // transcript row, not composer text, so a draft does not suppress
            // it. A turn that already has one is skipped by the identity-based
            // check inside `request`; the runtime replays a durable recap
            // without a model call.
            let returning_to_left_busy = restored_history
                && state.left_busy_session.as_ref() == Some(&state.session_id)
                && state
                    .transcript
                    .last_turn_end()
                    .is_some_and(|turn| terminal_allows_generated_recap(turn.status));
            if returning_to_left_busy {
                state.left_busy_session = None;
            }
            let away_due_now = (successful_turn && (state.away_during_turn || !was_viewing))
                || returning_to_left_busy;
            if away_due_now {
                state.away_during_turn = false;
                let visible = state.active_screen == Screen::Conversation
                    && state.status == RuntimeStatus::Idle
                    && !state.transcript.is_empty();
                if visible {
                    if let Some(effect) = crate::away_summary::request(state) {
                        effects.push(effect);
                    }
                } else {
                    state.recap_pending_until_visible = true;
                }
            }
            // The tail query for an open page: only when nothing is in flight.
            // A page that is not on screen owes nothing.
            effects.extend(page_tail_queries(state));
            effects
        }
        Action::Resize(cols, rows) => {
            // Ratatui clears the terminal on resize even if the bounded image
            // slot keeps its dimensions. Kitty must retransmit after that clear.
            if let Some(image) = &mut state.welcome_image {
                image.terminal_resized();
            }
            state.size = (cols, rows);
            state.conv.reply_copy.reset_hits();
            state.conv.summary_hover = None;
            if state.active_screen == Screen::Output {
                request_output_index(state)
            } else {
                Vec::new()
            }
        }
        Action::IdleTick(now) => {
            // A running turn appends durable rows that carry no client event —
            // a long tool's progress ticks — so an open `/trace` asks again on a
            // bounded cadence instead of keeping the rows it had when the tool
            // started. Read-only, single-flight, and only while the page is on
            // screen with a turn actually running.
            if state.active_screen == Screen::Trace
                && state.is_busy()
                && state.trace.live_refresh_due(now)
            {
                state.trace.track.mark_dirty();
            }
            page_tail_queries(state)
        }
        Action::FileCandidatesLoaded(files) => {
            state.file_candidates = files;
            Vec::new()
        }
        Action::ShellCompletionsLoaded(result) => shell::apply_result(state, result),
        Action::ExitImpactLoaded { generation, result } => {
            // A snapshot that answers after the dialog was dismissed (or
            // replaced), or after the terminal itself disappeared, must not
            // reopen a prompt the user can no longer see.
            if state.terminal_lost || generation != state.exit.generation {
                return Vec::new();
            }
            state.exit.inspecting = false;
            match result {
                Err(message) => {
                    // Nothing is known about running work, so nothing is
                    // stopped or left behind by a claim. Staying is the only
                    // honest outcome.
                    state.notification = Some(Notification {
                        level: NotificationLevel::Error,
                        message: state.t().exit_inspect_failed.replace("{}", &message),
                    });
                    Vec::new()
                }
                // No affected execution: this is the ordinary exit, and the
                // cleanup path still re-reads the runtime before leaving.
                Ok(impact) if impact.is_empty() => vec![Effect::Quit],
                Ok(impact) => open_exit_dialog(state, impact),
            }
        }
        Action::ExitRechecked { generation, result } => {
            if state.terminal_lost || generation != state.exit.generation {
                return Vec::new();
            }
            state.quit_pending = false;
            state.notification = None;
            let confirmed = state.exit.pending_continue.take();
            match result {
                Err(message) => {
                    state.notification = Some(Notification {
                        level: NotificationLevel::Error,
                        message: state.t().exit_inspect_failed.replace("{}", &message),
                    });
                    Vec::new()
                }
                Ok(current) => {
                    let Some(confirmed) = confirmed else {
                        return Vec::new();
                    };
                    if current.continue_block().is_some() || current.has_new_work(&confirmed) {
                        // The state changed after the user looked at the list:
                        // new work appeared, or something they were told could
                        // continue no longer can. Leaving now would do
                        // something they never agreed to, so ask again with the
                        // current facts.
                        state.notification = Some(Notification {
                            level: NotificationLevel::Warning,
                            message: state.t().exit_changed.to_string(),
                        });
                        return open_exit_dialog(state, current);
                    }
                    state.exit.continued_count = current.tasks.len();
                    state.running = false;
                    Vec::new()
                }
            }
        }
        Action::TerminalLost => {
            if state.terminal_lost {
                return Vec::new();
            }
            // No surface is left to ask. Run the same stop path once, with a
            // bounded wait, and report after the terminal is restored.
            state.terminal_lost = true;
            state.overlay = None;
            state.exit.inspecting = false;
            state.exit.pending_continue = None;
            state.quit_pending = true;
            let paused = state.t().quit_input_paused.to_string();
            for input in &mut state.pending_inputs {
                if input.session_id == state.session_id && input.is_queued() {
                    input.state = crate::pending_inputs::PendingInputState::Failed(paused.clone());
                }
            }
            vec![Effect::QuitSignal]
        }
        Action::CleanScanned(result) => {
            match result {
                Ok(plan) => state.clean.plan_ready(plan),
                Err(message) => state.clean.failed(message),
            }
            Vec::new()
        }
        Action::CleanRan(result) => {
            match result {
                Ok(report) => state.clean.finished(report),
                Err(message) => state.clean.failed(message),
            }
            Vec::new()
        }
        Action::ReplyCopied {
            session_id,
            target,
            result,
        } => {
            reply_copy::finish(state, session_id, target, result);
            Vec::new()
        }
        Action::UserShellOutputCopied(result) => {
            state.notification = Some(match result {
                Ok((receipt, count)) => Notification {
                    level: NotificationLevel::Info,
                    message: clipboard_notice(&receipt, count, state.locale),
                },
                Err(message) => Notification {
                    level: NotificationLevel::Warning,
                    message,
                },
            });
            Vec::new()
        }
        Action::OutputIndexReady { generation, result } => {
            let width = output_view_width(state);
            let Some(view) = state.output_view.as_mut() else {
                return Vec::new();
            };
            if view.generation != generation {
                return Vec::new();
            }
            match result {
                Ok(index) if index.width != width => {
                    // The terminal changed width while the scan ran. The
                    // completion belongs to a layout that is no longer on
                    // screen; rebuild instead of applying stale rows.
                    request_output_index(state)
                }
                Ok(index) => {
                    view.apply_index(index);
                    Vec::new()
                }
                Err(message) => {
                    view.loading = false;
                    view.error = Some(message);
                    Vec::new()
                }
            }
        }
        Action::OutputPagerFinished(result) => {
            if let Err(message) = result {
                state.notification = Some(Notification {
                    level: NotificationLevel::Warning,
                    message,
                });
            }
            Vec::new()
        }
        // Search results are applied only when they answer the query the page
        // is showing. A late worker from an older keystroke is discarded.
        Action::FindTranscriptReady {
            generation,
            hits,
            capped,
        } => {
            crate::find::apply_transcript_results(state, generation, hits, capped);
            Vec::new()
        }
        Action::FindArtifactReady {
            generation,
            request,
            outcome,
        } => {
            crate::find::apply_artifact_result(state, generation, &request, outcome);
            Vec::new()
        }
        Action::EffectCompleted(completion) => {
            apply_effect_completion(state, completion);
            Vec::new()
        }
        Action::UrlOpened { url, result } => {
            state.notification = Some(match result {
                Ok(()) => Notification {
                    level: NotificationLevel::Info,
                    message: format!("系统已接受 URL，并交给默认浏览器：{url}"),
                },
                Err(message) => Notification {
                    level: NotificationLevel::Warning,
                    message: format!("无法在浏览器打开 {url}：{message}"),
                },
            });
            Vec::new()
        }
        Action::EditorFinished(result) => {
            if state.bots.soul_edit.is_some() {
                return crate::bots::finish_soul_edit(state, result);
            }
            match result {
                // An empty buffer is a decision, not a failure: the user wiped
                // the prompt in the editor and meant to start over.
                Ok(text) => {
                    state.composer.replace(text.trim_end_matches('\n'));
                    touch_slash_filter(state);
                }
                Err(message) => {
                    state.notification = Some(Notification {
                        level: NotificationLevel::Warning,
                        message: format!("外部编辑器未能打开：{message}"),
                    });
                }
            }
            Vec::new()
        }
        Action::UpdateStep(step) => {
            state
                .update
                .get_or_insert_with(crate::update::UpdateView::new)
                .apply(step);
            Vec::new()
        }
        Action::UpdateFinished(outcome) => {
            if let Some(view) = state.update.as_mut() {
                view.finish(outcome);
                if view.wants_restart() && !state.quit_pending {
                    // The binary on disk is already the new one; the CLI will
                    // replace this process after the terminal is restored.
                    state.restart_requested = true;
                    state.running = false;
                }
            }
            Vec::new()
        }
        Action::Paste(text) => {
            state.disarm_ctrlc();
            // Only a truly empty payload is treated as a clipboard image
            // (bracketed paste cannot carry image bytes). Whitespace-only
            // pastes are real text and must not be discarded as images.
            if text.is_empty() {
                vec![Effect::Send(ClientCommand::AddClipboardImage {
                    session_id: state.session_id.clone(),
                })]
            } else if let Some(image) = paste_image::pasted_image(&text) {
                // The terminal could not put the bytes in the paste, so it
                // wrote a file and pasted the path. The user pasted a picture;
                // staging it is the runtime's answer (`AttachmentAdded`).
                vec![Effect::Send(ClientCommand::AddAttachment {
                    session_id: state.session_id.clone(),
                    path: image.path,
                    name: image.name,
                })]
            } else if state
                .overlay
                .as_mut()
                .is_some_and(|ov| ov.insert_text(&text))
            {
                // A paste while an interaction owns typing answers that
                // interaction — an open question, or the query of a searchable
                // picker. It must not vanish into the composer behind the
                // overlay; and a picker with no query must not swallow it,
                // which is why a refusal falls through to the composer below.
                Vec::new()
            } else {
                let mut effects = shell::insert_text(state, &text, true);
                effects.extend(request_file_candidates(state));
                effects
            }
        }
        Action::TextInput(text) => {
            state.disarm_ctrlc();
            clear_quit_confirm_notification(state);
            if !text.is_empty()
                && state
                    .overlay
                    .as_mut()
                    .is_some_and(|ov| ov.insert_text(&text))
            {
                // A coalesced typing/paste burst is text like any other: it
                // belongs to whichever surface owns typing — the open question
                // (same as the single-key Char path, R004 F2), or a searchable
                // picker's query — not to the composer behind the overlay.
                return Vec::new();
            }
            if !text.is_empty()
                && state.overlay.is_none()
                && state.active_screen == Screen::Conversation
            {
                // Typing always claims Input focus (parity with the single-key
                // Char path). Without this, coalesced typing bursts insert but
                // leave focus on the Conversation after a mouse click/scroll, so
                // the composer stays muted and ↑/↓ keep scrolling — typing feels
                // dead even though the text landed.
                state.workbench_focus = WorkbenchFocus::Input;
                // PTY paste without bracketed-paste arrives as a key burst;
                // still fold large multi-line blobs like Action::Paste. The
                // shared insertion path also recognises a leading `!`.
                shell::insert_text(state, &text, false);
            }
            request_file_candidates(state)
        }
        Action::Key(key) => {
            let effects = handle_key(state, key);
            // The disclosure hint follows the keyboard focus region only when
            // the keyboard claimed it; pointer focus clears this flag.
            state.conv.keyboard_focus = state.workbench_focus == WorkbenchFocus::Conversation;
            if let Some(attachments) = state.composer.take_restored_attachments()
                && state.surface == SurfaceFocus::Main
            {
                state.pending_attachments = attachments;
            }
            // One choke point for the image invariant: whatever that key did
            // to the text, the tokens left in it and the staged images are
            // brought back into agreement before anything is drawn or sent.
            reconcile_images(state);
            state.composer.reconcile_file_references();
            effects
        }
        Action::Mouse(mouse) => handle_mouse(state, mouse),
        Action::SelectionTick => handle_selection_tick(state),
    }
}

/// Retire the notice a rejected command left above the input.
///
/// Only the exact notice that rejection produced is cleared: a later,
/// unrelated warning on the same row is left alone. The failure itself is not
/// erased — `RuntimeEvent::Notification` already recorded it as a durable
/// `TranscriptItem::Error` when it arrived.
pub(crate) fn clear_command_notice(state: &mut AppState) {
    let Some(message) = state.command_notice.take() else {
        return;
    };
    if state
        .notification
        .as_ref()
        .is_some_and(|notice| notice.message == message)
    {
        state.notification = None;
    }
}

fn apply_effect_completion(state: &mut AppState, completion: EffectCompletion) {
    match completion {
        EffectCompletion::QuitFinished(result) => {
            state.quit_pending = false;
            match result {
                Ok(()) => state.running = false,
                Err(message) => {
                    state.disarm_ctrlc();
                    state.notification = Some(Notification {
                        level: NotificationLevel::Error,
                        message: state.t().quit_stop_failed.replace("{}", &message),
                    });
                }
            }
        }
        EffectCompletion::TerminalLostCleanupFinished(result) => {
            // The terminal is gone; a failed or timed-out stop is recorded for
            // the launcher to print, never turned into a successful stop and
            // never used to keep a headless process alive.
            state.quit_pending = false;
            state.exit.stop_unconfirmed = result.err();
            state.running = false;
        }
        EffectCompletion::CommandDelivered => {
            // The rejected invocation's notice no longer describes anything
            // that is still true about this client.
            clear_command_notice(state);
        }
        EffectCompletion::SteerCommandDelivered(command) => {
            crate::pending_steer::completed(state, &command, true)
        }
        EffectCompletion::CommandRejected {
            command,
            command_id,
            message,
            code,
            snapshot,
        } => {
            // `/recover`'s freshness read is not a user-visible command: a
            // rejection means the runtime could not answer, so say the state
            // could not be read and leave the command available to retry.
            if matches!(command, ClientCommand::OpenSession { .. }) && state.recovery_resync_pending
            {
                state.recovery_resync_pending = false;
                tracing::warn!(%message, "recovery resync failed");
                state.notification = Some(Notification {
                    level: NotificationLevel::Error,
                    message: state.t().recovery_resync_failed.to_string(),
                });
                return;
            }
            let settings_page_error = state.active_screen == Screen::Settings
                && crate::settings::is_edit_command(&command);
            let mcp_page_error = state.active_screen == Screen::Mcp
                && matches!(command, ClientCommand::ManageMcp { .. });
            let schedules_page_error = state.active_screen == Screen::Schedules
                && matches!(command, ClientCommand::ManageSchedule { .. });
            let bots_page_error = matches!(command, ClientCommand::ManageBots { .. });
            // The scope picker's facts query is not a command the person
            // issued: a failure leaves the picker usable and says why, rather
            // than writing a command-rejection row into the conversation.
            let scope_facts_error = matches!(command, ClientCommand::QueryReviewScopes { .. });
            // A settle can arrive after the user moved to another session.
            // Applying that snapshot would retarget the view and the unsent
            // draft. Only the session currently on screen may be confirmed.
            if let Some(snapshot) = snapshot_for_current_session(state, snapshot) {
                runtime_apply::apply_session_confirmation(state, snapshot, false);
            }
            // A rejected switch is a definite answer only for the command
            // that carried it. Clearing on ANY rejection let an unrelated
            // failure (a rename, a permission edit) erase a model choice the
            // runtime had not even answered yet, and then its confirmation
            // arrived with nothing left to settle.
            if state
                .pending_model
                .as_ref()
                .is_some_and(|pending| pending.command_id == command_id)
            {
                state.pending_model = None;
            }
            crate::pending_steer::completed(state, &command, false);
            if scope_facts_error {
                state.review_scope_query = None;
                overlay_keys::review_scope_failed(state, &message);
                return;
            }
            // Nothing is being stopped: the row goes back to offering a stop.
            if let ClientCommand::CancelToolCall { call_id, .. } = &command {
                state
                    .transcript
                    .set_tool_stop(call_id, crate::transcript::StopRequest::None);
            }
            if settings_page_error {
                // A full-viewport page does not paint the conversation's notice
                // row; the rejection belongs in the page's own status line.
                crate::settings::observe_rejection(state, &message, code.as_deref());
            } else if mcp_page_error {
                crate::mcp::observe_command_failure(state, Some(&message));
            } else if schedules_page_error {
                crate::schedules::observe_command_failure(state, Some(&message));
            } else if bots_page_error {
                crate::bots::observe_command_failure(state, Some(&message));
            } else {
                // One durable fact in the conversation, one transient row
                // above the input. The row retires when this invocation stops
                // being the last thing the person did; the record stays.
                state.transcript.push_error(message.clone());
                state.command_notice = Some(message.clone());
                state.notification = Some(Notification {
                    level: NotificationLevel::Error,
                    message,
                });
            }
        }
        EffectCompletion::CommandUncertain {
            command,
            command_id,
            snapshot,
        } => {
            // Same session gate as a rejection: an uncertain result for a
            // session the user has already left must not count as a resync
            // of the session now on screen.
            let current = snapshot_for_current_session(state, snapshot);
            let resynced = current.is_some();
            if let Some(snapshot) = current {
                runtime_apply::apply_session_confirmation(state, snapshot, false);
            }
            // A switch with no definite answer is reported as unknown — never
            // as applied. Only the command that carried THIS choice speaks for
            // it; another command's unknown outcome says nothing about it.
            if let Some(pending) = state
                .pending_model
                .clone()
                .filter(|pending| pending.command_id == command_id)
            {
                state.notification = Some(Notification {
                    level: NotificationLevel::Warning,
                    message: state
                        .t()
                        .model_switch_unknown
                        .replace("{model}", &pending.model.to_string()),
                });
            }
            // `/recover` asked for a fresh runtime answer and did not get a
            // definite one. It is a read, so retrying is safe: settle the
            // request from whatever evidence arrived, otherwise say it could
            // not be read.
            if matches!(command, ClientCommand::OpenSession { .. }) && state.recovery_resync_pending
            {
                state.recovery_resync_pending = false;
                if state.interrupted_tool_calls.is_empty() {
                    state.notification = Some(Notification {
                        level: if resynced {
                            NotificationLevel::Info
                        } else {
                            NotificationLevel::Error
                        },
                        message: if resynced {
                            state.t().recovery_nothing_to_ack.to_string()
                        } else {
                            state.t().recovery_resync_failed.to_string()
                        },
                    });
                } else {
                    let _ = overlay_keys::open_recovery_confirm(state);
                }
                return;
            }
            crate::pending_steer::completed(state, &command, false);
            // The stop may or may not have reached the runtime. A call still
            // running says exactly that; one that settled says how.
            if let ClientCommand::CancelToolCall { call_id, .. } = &command {
                state
                    .transcript
                    .set_tool_stop(call_id, crate::transcript::StopRequest::Uncertain);
            }
            let is_stop = matches!(
                command,
                ClientCommand::CancelTask { .. }
                    | ClientCommand::CancelCurrentTurn { .. }
                    | ClientCommand::InterruptCurrentTurn { .. }
                    | ClientCommand::CancelToolCall { .. }
                    | ClientCommand::CancelChild { .. }
            );
            let message = match (is_stop, resynced) {
                (true, true) => state.t().stop_outcome_unknown_synced,
                (true, false) => state.t().stop_outcome_unknown_unreachable,
                (false, true) => state.t().command_outcome_unknown_synced,
                (false, false) => state.t().command_outcome_unknown_unreachable,
            };
            let settings_page_error = state.active_screen == Screen::Settings
                && crate::settings::is_edit_command(&command);
            let mcp_page_error = state.active_screen == Screen::Mcp
                && matches!(command, ClientCommand::ManageMcp { .. });
            let schedules_page_error = state.active_screen == Screen::Schedules
                && matches!(command, ClientCommand::ManageSchedule { .. });
            let bots_page_error = matches!(command, ClientCommand::ManageBots { .. });
            if !resynced {
                // Delivery is uncertain: the runtime may already be executing.
                // Fail closed until reconnect/snapshot establishes authority;
                // never expose Idle and permit a duplicate turn.
                state.runtime_connected = false;
            }
            if settings_page_error {
                crate::settings::observe_uncertain(state);
            } else if mcp_page_error {
                crate::mcp::observe_command_failure(state, None);
            } else if schedules_page_error {
                crate::schedules::observe_command_failure(state, None);
            } else if bots_page_error {
                crate::bots::observe_command_failure(state, None);
            } else {
                state.notification = Some(Notification {
                    level: NotificationLevel::Error,
                    message: message.to_string(),
                });
            }
        }
        EffectCompletion::SubmissionUnconfirmed { command_id } => {
            let mut posted_steer_id = None;
            if let Some(pending) = state
                .pending_submissions
                .iter_mut()
                .find(|pending| pending.command_id == command_id)
            {
                pending.unconfirmed = true;
                if let ClientCommand::SteerCurrentTurn {
                    message_id: Some(id),
                    ..
                } = &pending.command
                {
                    posted_steer_id = Some(id.clone());
                }
                state.notification = Some(Notification {
                    level: NotificationLevel::Warning,
                    message: state.t().submission_unconfirmed.to_string(),
                });
            }
            // The row this client painted must not keep claiming "sending":
            // no answer proves whether the runtime has the text. A runtime
            // admission that already arrived is a stronger fact and stands.
            if let Some(id) = posted_steer_id
                && state
                    .transcript
                    .input_state(&id)
                    .is_some_and(|state| matches!(state, crate::transcript::InputDelivery::Sending))
            {
                state
                    .transcript
                    .set_input_state(&id, crate::transcript::InputDelivery::Unknown);
            }
            if let Some(item) = pending_input_for(state, &command_id) {
                item.state = crate::pending_inputs::PendingInputState::DeliveryUnknown(command_id);
            }
        }
        EffectCompletion::SubmissionDelivered {
            command_id,
            snapshot,
        } => {
            let Some(pending) = take_pending_submission(state, &command_id) else {
                return;
            };
            let settled_after_dispatch = state.settled_turns != pending.settled_turns;
            if let Some(snapshot) = snapshot_for_current_session(state, snapshot) {
                runtime_apply::apply_session_confirmation(state, snapshot, settled_after_dispatch);
            }
            // Admitted: the 待发送 item leaves the local queue. Its message is
            // already in the transcript under the runtime's identity — the
            // admission event painted it, so this is not where a second row is
            // created.
            if let Some(index) = pending_input_index(state, &command_id) {
                state.pending_inputs.remove(index);
                forget_pending_input_row(state);
            }
            if pending.unconfirmed {
                state.notification = Some(Notification {
                    level: NotificationLevel::Info,
                    message: state.t().submission_confirmed.to_string(),
                });
            }
        }
        EffectCompletion::SubmissionUnresolvable {
            command_id,
            snapshot,
        } => {
            let Some(pending) = take_pending_submission(state, &command_id) else {
                return;
            };
            // It may have run: out of 待发送 (one click would run it again)
            // and into the conversation with the note below.
            if let Some(index) = pending_input_index(state, &command_id) {
                state.pending_inputs.remove(index);
                forget_pending_input_row(state);
            }
            let settled_after_dispatch = state.settled_turns != pending.settled_turns;
            match snapshot_for_current_session(state, snapshot) {
                Some(snapshot) => {
                    runtime_apply::apply_session_confirmation(
                        state,
                        snapshot,
                        settled_after_dispatch,
                    );
                }
                // Busy was this input's own optimism; with no snapshot, undo
                // exactly that.
                None if state.pending_submissions.is_empty()
                    && !matches!(pending.command, ClientCommand::SteerCurrentTurn { .. }) =>
                {
                    state.status = RuntimeStatus::Idle;
                }
                None => {}
            }
            // The old input stays in the conversation, never in the composer:
            // it may have run, and one Enter would run it again. A steered
            // message already has its identity-bearing row; an outcome this
            // client could not confirm is recorded on that row.
            let mut recorded = false;
            if let ClientCommand::SteerCurrentTurn {
                message_id: Some(id),
                ..
            } = &pending.command
                && state.transcript.input_state(id).is_some_and(|state| {
                    matches!(
                        state,
                        crate::transcript::InputDelivery::Sending
                            | crate::transcript::InputDelivery::Unknown
                    )
                })
            {
                state
                    .transcript
                    .set_input_state(id, crate::transcript::InputDelivery::Unknown);
                recorded = true;
            }
            if !recorded
                && let Some(text) = submit::turn_input_text(&pending.command)
                && !state
                    .transcript
                    .items()
                    .iter()
                    .any(|item| matches!(item, crate::transcript::TranscriptItem::User(shown) if shown == text))
            {
                state.transcript.push_user(text.to_string());
            }
            state
                .transcript
                .push_note(state.t().submission_unresolvable_note.to_string());
            state.notification = Some(Notification {
                level: NotificationLevel::Warning,
                message: state.t().submission_unresolvable.to_string(),
            });
        }
        EffectCompletion::SubmissionRejected {
            command_id,
            message,
            recovery,
            snapshot,
        } => {
            let Some(pending) = take_pending_submission(state, &command_id) else {
                return;
            };
            let settled_after_dispatch = state.settled_turns != pending.settled_turns;
            match snapshot_for_current_session(state, snapshot) {
                Some(snapshot) => {
                    runtime_apply::apply_session_confirmation(
                        state,
                        snapshot,
                        settled_after_dispatch,
                    );
                }
                // Busy was this input's own optimism (a steer rides a turn the
                // runtime reported); with no snapshot, undo exactly that.
                None if state.pending_submissions.is_empty()
                    && !matches!(
                        pending.command,
                        ClientCommand::SteerCurrentTurn { .. }
                            | ClientCommand::SteerUserInput { .. }
                    ) =>
                {
                    state.status = RuntimeStatus::Idle;
                }
                None => {}
            }
            // A refused 待发送 item stays where the user left it, still unsent;
            // any other turn input goes back to the composer.
            let restored_to_composer = match pending_input_for(state, &command_id) {
                Some(item) => {
                    item.state = crate::pending_inputs::PendingInputState::Failed(message.clone());
                    false
                }
                None => {
                    // A locally painted row the runtime refused never became a
                    // message. Remove only that unproven row: an admission or
                    // settlement already observed is a fact and stays.
                    if let ClientCommand::SteerCurrentTurn {
                        message_id: Some(id),
                        ..
                    }
                    | ClientCommand::SteerUserInput {
                        message_id: Some(id),
                        ..
                    } = &pending.command
                        && state.transcript.input_state(id).is_some_and(|state| {
                            matches!(
                                state,
                                crate::transcript::InputDelivery::Sending
                                    | crate::transcript::InputDelivery::Unknown
                            )
                        })
                    {
                        state.transcript.remove_input(id);
                    }
                    submit::restore_turn_input(state, pending.command);
                    true
                }
            };
            // The copy names where the input actually is. A recovery stop also
            // names its own next step; the runtime's raw diagnostic would bury
            // it and is not user copy, but it stays in the log.
            tracing::warn!(reason = %message, recovery, "submission rejected");
            // The gateway is the acknowledgement, and `/recover` only parses at
            // the START of the composer. The restored draft now occupies it, so
            // pointing the user at `/recover` would require destroying what was
            // just preserved. Present the same explicit, safe-by-default
            // confirmation here; the runtime still owns the decision.
            let acknowledgement_shown = recovery && !state.interrupted_tool_calls.is_empty();
            if acknowledgement_shown {
                let _ = overlay_keys::open_recovery_confirm(state);
            }
            let text = if recovery {
                if acknowledgement_shown {
                    state.t().recovery_submission_paused.to_string()
                } else {
                    state.t().recovery_submission_rejected.to_string()
                }
            } else if restored_to_composer {
                state.t().submission_rejected.to_string()
            } else {
                state.t().submission_rejected_queued.to_string()
            };
            state.notification = Some(Notification {
                level: NotificationLevel::Error,
                message: text,
            });
        }
        EffectCompletion::InteractionDelivered { key } => {
            state.interaction_command_ids.remove(&key);
            // The sticky uncertainty is resolved only by this same key being
            // delivered; a different interaction's delivery proves nothing
            // about the one still waiting.
            if state.uncertain_interaction_key.as_deref() == Some(key.as_str()) {
                state.uncertain_interaction_key = None;
                let copy = state.t().interaction_uncertain_pending;
                if state.notification.as_ref().is_some_and(|notice| {
                    notice.level == NotificationLevel::Error && notice.message == copy
                }) {
                    state.notification = None;
                }
            }
            overlay_keys::advance_overlay(state);
        }
        EffectCompletion::InteractionUncertain {
            key,
            restore,
            snapshot,
        } => {
            let still_pending = snapshot
                .as_ref()
                .is_none_or(|snap| snapshot_awaits_interaction(snap, &key));
            if still_pending {
                overlay_keys::restore_interaction_overlay(state, restore);
                state.uncertain_interaction_key = Some(key);
                state.notification = Some(Notification {
                    level: NotificationLevel::Error,
                    message: state.t().interaction_uncertain_pending.to_string(),
                });
            } else {
                state.interaction_command_ids.remove(&key);
                if state.uncertain_interaction_key.as_deref() == Some(key.as_str()) {
                    state.uncertain_interaction_key = None;
                }
                overlay_keys::advance_overlay(state);
                state.notification = Some(Notification {
                    level: NotificationLevel::Info,
                    message: state.t().interaction_uncertain_synced.to_string(),
                });
            }
        }
    }
}

/// A settle can land after the user switched sessions; resyncing from the old
/// session's snapshot would switch the view back.
fn snapshot_for_current_session(
    state: &AppState,
    snapshot: Option<Box<leveler_client_protocol::UiSessionSnapshot>>,
) -> Option<leveler_client_protocol::UiSessionSnapshot> {
    snapshot.map(|snapshot| *snapshot).filter(|snapshot| {
        if snapshot.id != state.session_id {
            return false;
        }
        // The draft key is the repository plus the session id. A late settle
        // for the same id in another repository must not retarget the view
        // or the unsent draft. An unbound view can still take its first
        // snapshot.
        match (&state.repository, &snapshot.repository) {
            (Some(current), Some(incoming)) => current == incoming,
            _ => true,
        }
    })
}

fn take_pending_submission(
    state: &mut AppState,
    command_id: &CommandId,
) -> Option<PendingSubmission> {
    let index = state
        .pending_submissions
        .iter()
        .position(|pending| &pending.command_id == command_id)?;
    Some(state.pending_submissions.remove(index))
}

fn snapshot_awaits_interaction(
    snap: &leveler_client_protocol::UiSessionSnapshot,
    key: &str,
) -> bool {
    snap.pending_interactions
        .iter()
        .any(|pending| match pending {
            leveler_client_protocol::UiPendingInteraction::Approval(request) => {
                format!("a:{}", request.id.as_str()) == key
            }
            leveler_client_protocol::UiPendingInteraction::Clarification(request) => {
                format!("c:{}", request.id.as_str()) == key
            }
            leveler_client_protocol::UiPendingInteraction::DefinitionTrust(request) => {
                format!("d:{}", request.id.as_str()) == key
            }
        })
}

/// Mouse handling for every page that is not the conversation.
///
/// The pages that own a viewport of their own (the activity detail, the jobs
/// list) answer above this and never reach here. What is left is the shape
/// every other page shares: the wheel scrolls the body under the pointer, and
/// a click selects the row under it. Both are the page's own actions — the
/// same ones its keyboard bindings run — so the two inputs cannot diverge.
fn pane_mouse(state: &mut AppState, mouse: MouseEvent) -> Option<Vec<Effect>> {
    let split = state.page_split?;
    if split.screen != state.active_screen || split.screen == Screen::ActivityList {
        return None;
    }
    let point = (mouse.column, mouse.row).into();
    let moving = matches!(mouse.kind, MouseEventKind::Moved);
    if split.layout.detail.width > 0
        && split.layout.detail.height > 0
        && split.layout.detail.contains(point)
    {
        // Hover belongs to the row under the pointer, not to keyboard focus.
        // Only a click or a wheel notch hands the detail pane the keys.
        if moving {
            state.list_hover = None;
            return Some(Vec::new());
        }
        state.page_focus = crate::layout::SplitFocus::Detail;
        match mouse.kind {
            MouseEventKind::ScrollUp => {
                state.page_scroll = state.page_scroll.saturating_sub(3);
            }
            MouseEventKind::ScrollDown => {
                state.page_scroll = state.page_scroll.saturating_add(3);
            }
            _ => {}
        }
        return Some(Vec::new());
    }
    if split.layout.primary.width > 0
        && split.layout.primary.height > 0
        && split.layout.primary.contains(point)
    {
        if !moving {
            state.page_focus = crate::layout::SplitFocus::Primary;
        }
        // A move still falls through to the page's row hit map so hover can
        // follow the row without taking keyboard focus from the detail.
        return None;
    }
    if split.layout.dual
        && split.layout.divider.width > 0
        && split.layout.divider.height > 0
        && split.layout.divider.contains(point)
    {
        if moving {
            state.list_hover = None;
        }
        return Some(Vec::new());
    }
    None
}

fn screen_mouse(state: &mut AppState, mouse: MouseEvent) -> Vec<Effect> {
    let point = (mouse.column, mouse.row).into();
    let hit = state
        .screen_rows
        .iter()
        .find(|(rect, _)| rect.contains(point))
        .map(|(_, key)| key.clone());
    if matches!(mouse.kind, MouseEventKind::Moved) {
        state.list_hover = hit.map(|key| crate::state::ListHover {
            screen: state.active_screen,
            key,
        });
        return Vec::new();
    }
    match mouse.kind {
        MouseEventKind::Down(MouseButton::Left) => {
            state.list_hover = hit.clone().map(|key| crate::state::ListHover {
                screen: state.active_screen,
                key,
            });
            match hit {
                Some(key) => screen_nav::select_row(state, &key),
                None => Vec::new(),
            }
        }
        MouseEventKind::ScrollUp => {
            screen_nav::wheel_page(state, -1);
            Vec::new()
        }
        MouseEventKind::ScrollDown => {
            screen_nav::wheel_page(state, 1);
            Vec::new()
        }
        _ => Vec::new(),
    }
}

/// Mouse on the side thread: the wheel scrolls that thread, and the header
/// `←` is Esc. The composer keeps the wheel, the same way the main composer does.
fn btw_mouse(state: &mut AppState, mouse: MouseEvent) -> Vec<Effect> {
    if mouse.modifiers.contains(KeyModifiers::SHIFT) {
        return Vec::new();
    }
    match mouse.kind {
        MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => {
            if point_in_rect(mouse.column, mouse.row, state.input_rect) {
                return Vec::new();
            }
            // `scroll` counts lines up from the live bottom, so wheel-up
            // (older) increases it. Three lines matches the main transcript.
            if mouse.kind == MouseEventKind::ScrollUp {
                state.btw.scroll = state.btw.scroll.saturating_add(3);
            } else {
                state.btw.scroll = state.btw.scroll.saturating_sub(3);
            }
        }
        MouseEventKind::Down(MouseButton::Left) => {
            if let Some((row, x0, x1)) = state.back_hit
                && mouse.row == row
                && (x0..x1).contains(&mouse.column)
            {
                leave_btw(state);
            }
        }
        _ => {}
    }
    Vec::new()
}

/// Mouse: wheel scrolls Conversation; drag selects text with edge auto-scroll; release copies.
///
/// `Shift`+mouse is ignored so the terminal can offer native selection as a fallback
/// when mouse capture is not fully exclusive.
fn handle_mouse(state: &mut AppState, mouse: MouseEvent) -> Vec<Effect> {
    if crate::image_preview::gallery::mouse(state, mouse) {
        return Vec::new();
    }
    // Pointer input owns the interaction modality: a click, drag, or wheel
    // releases the keyboard-focus affordance without moving workbench focus.
    if !matches!(mouse.kind, MouseEventKind::Moved) {
        state.conv.keyboard_focus = false;
    }
    if matches!(mouse.kind, MouseEventKind::Moved) {
        let hover = if mouse.modifiers.contains(KeyModifiers::SHIFT) {
            None
        } else {
            crate::conversation::interaction::summary_hover_candidate(
                state,
                mouse.column,
                mouse.row,
            )
        };
        state.conv.summary_hover = hover;
    }
    // A secondary-page overlay owns the foreground. It is keyboard-only for
    // now, but the pointer must still be consumed here: a click, wheel or hover
    // must never reach the page underneath a pending decision. The
    // Conversation's inline decision card keeps its existing pointer behavior,
    // including while the side thread is the focused surface.
    if state.overlay.is_some() && state.active_screen != Screen::Conversation {
        return Vec::new();
    }
    // Any pointer event ends the just-inserted preview. Movement also retargets
    // the chip under the pointer; a click keeps the hover the last move set.
    state.image_post_insert = None;
    if matches!(mouse.kind, MouseEventKind::Moved)
        && !matches!(state.active_screen, Screen::Conversation | Screen::Memory)
    {
        // Every modal page republishes hover from its own hit map; a move that
        // lands on no row must clear the previous row first.
        state.list_hover = None;
    }
    if matches!(mouse.kind, MouseEventKind::Moved) {
        let on_composer = state
            .image_chip_hits
            .iter()
            .find(|hit| hit.row == mouse.row && (hit.x0..hit.x1).contains(&mouse.column));
        if let Some(hit) = on_composer {
            state.image_hover = Some(hit.index);
            state.sent_image_hover = None;
        } else if let Some(hit) = state
            .sent_image_hits
            .iter()
            .find(|hit| hit.row == mouse.row && (hit.x0..hit.x1).contains(&mouse.column))
        {
            state.sent_image_hover = Some((hit.item, hit.index));
            state.image_hover = None;
        } else {
            state.image_hover = None;
            state.sent_image_hover = None;
        }
    }
    // The side thread owns the viewport. Its wheel and its back glyph must not
    // fall through to the main transcript, whose last rect still overlaps.
    if state.surface == crate::btw::SurfaceFocus::Btw && state.active_screen == Screen::Conversation
    {
        return btw_mouse(state, mouse);
    }
    // An approval or clarification sits in the composer slot and asks about the
    // conversation above it. A wheel over that viewport still scrolls it. The
    // wheel over the prompt itself, and every click, stay with the prompt.
    if conversation_scroll_reaches_through(state)
        && !mouse.modifiers.contains(KeyModifiers::SHIFT)
        && matches!(
            mouse.kind,
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown
        )
    {
        let over_conv = point_in_rect(mouse.column, mouse.row, state.conv.rect);
        let over_jump = point_in_rect(mouse.column, mouse.row, state.conv.scroll_bottom_rect);
        if over_conv || over_jump {
            state.disarm_ctrlc();
            clear_quit_confirm_notification(state);
            state.workbench_focus = WorkbenchFocus::Conversation;
            // The wheel moves the chip out from under a stationary pointer.
            state.image_hover = None;
            state.sent_image_hover = None;
            interaction::clear_selection_drag(state);
            state.conv.selection.clear();
            let delta = if mouse.kind == MouseEventKind::ScrollUp {
                -3
            } else {
                3
            };
            interaction::scroll_by(state, delta);
        }
        return Vec::new();
    }
    if state.overlay.is_some()
        || (state.surface == SurfaceFocus::Main && state.history_search.is_some())
    {
        return Vec::new();
    }
    // Shift+drag: do not capture selection — leave room for terminal-native select.
    if mouse.modifiers.contains(KeyModifiers::SHIFT) {
        return Vec::new();
    }
    // A modal owns the pointer. Tab and close hits are the chrome; a click
    // outside is one Esc. Workbench controls painted underneath (shell stop,
    // completion, pending steer) must not see the same event.
    let hosted = crate::workspace::hosts(state.active_screen);
    if hosted && let Some(effects) = crate::workspace::chrome_mouse(state, mouse) {
        return effects;
    }
    if !hosted
        && !state.completion.open
        && let Some(effects) = crate::pending_steer::mouse(state, mouse)
    {
        return effects;
    }

    // The completion menu owns the pointer over itself: wheel moves the
    // selection, movement highlights, a click accepts (never executes).
    if !hosted && state.completion.open {
        let point = (mouse.column, mouse.row);
        match mouse.kind {
            MouseEventKind::ScrollUp => {
                state.completion.move_selection(-1);
                return Vec::new();
            }
            MouseEventKind::ScrollDown => {
                state.completion.move_selection(1);
                return Vec::new();
            }
            MouseEventKind::Moved => {
                if let Some(rect) = state.completion.rect
                    && rect.contains(point.into())
                {
                    let row = mouse.row.saturating_sub(rect.y) as usize;
                    let index = state.completion.visible_start + row;
                    if index < state.completion.items.len() {
                        state.completion.selected = index;
                        state.completion.hovered = Some(index);
                    }
                }
                return Vec::new();
            }
            MouseEventKind::Down(MouseButton::Left) => {
                if let Some(rect) = state.completion.rect
                    && rect.contains(point.into())
                {
                    let row = mouse.row.saturating_sub(rect.y) as usize;
                    let index = state.completion.visible_start + row;
                    if index < state.completion.items.len() {
                        state.completion.selected = index;
                        return shell::accept_selected(state);
                    }
                    return Vec::new();
                }
                state.completion.close();
            }
            _ => {}
        }
    }

    // Clickable background control on the fixed live-activity row. The same
    // execution changes owner; this never spawns a second command.
    if !hosted
        && matches!(mouse.kind, MouseEventKind::Down(MouseButton::Left))
        && point_in_rect(mouse.column, mouse.row, state.shell_live_background_rect)
        && let Some(shell) = state.running_user_shell()
    {
        let execution_id = shell.id.clone();
        return vec![Effect::Send(ClientCommand::BackgroundUserShell {
            session_id: state.session_id.clone(),
            execution_id,
        })];
    }

    // Clickable stop on the fixed live-activity row.
    if !hosted
        && matches!(mouse.kind, MouseEventKind::Down(MouseButton::Left))
        && point_in_rect(mouse.column, mouse.row, state.shell_live_stop_rect)
        && let Some(shell) = state.running_user_shell()
    {
        let execution_id = shell.id.clone();
        return vec![Effect::Send(ClientCommand::CancelUserShell {
            session_id: state.session_id.clone(),
            execution_id,
        })];
    }
    if matches!(state.active_screen, Screen::Activity | Screen::ActivityList)
        && matches!(mouse.kind, MouseEventKind::Down(MouseButton::Left))
        && let Some((_, _, task_id)) =
            state
                .background_stop_hits
                .iter()
                .find(|(screen, rect, id)| {
                    *screen == state.active_screen
                        && rect.contains((mouse.column, mouse.row).into())
                        && (*screen == Screen::ActivityList
                            || state.activity_open.as_ref()
                                == Some(&crate::activity::ActivityId::Background(id.clone())))
                })
    {
        return screen_nav::cancel_background_task(state, task_id);
    }
    // The header's `←` glyph is the mouse's Esc: a click runs the same
    // one-level back, so a detail opened from the issue page returns to the
    // issue page. Which pages have a `←` is not listed here — a page publishes
    // `back_hit` when it paints the glyph, so the click resolves against
    // exactly what is on screen and a page inherits the binding by drawing the
    // shell's header. Checked before any page's body hits: the nav is chrome,
    // and a page's own regions must never swallow it.
    if state.active_screen != Screen::Conversation
        && matches!(mouse.kind, MouseEventKind::Down(MouseButton::Left))
        && let Some((row, x0, x1)) = state.back_hit
        && mouse.row == row
        && (x0..x1).contains(&mouse.column)
    {
        return screen_nav::back(state);
    }
    // A P3 detail pane owns pointer hover/click/wheel inside its own rect.
    // Clicks never select a list row through the detail; the divider is inert.
    if let Some(effects) = pane_mouse(state, mouse) {
        return effects;
    }
    if state.active_screen == Screen::Tasks {
        return crate::tasks::handle_mouse(state, mouse);
    }
    if state.active_screen == Screen::Doctor {
        return crate::doctor::handle_mouse(state, mouse);
    }
    if state.active_screen == Screen::Mcp {
        return crate::mcp::handle_mouse(state, mouse);
    }
    if state.active_screen == Screen::Settings {
        return crate::settings::handle_mouse(state, mouse);
    }
    if state.active_screen == Screen::Help {
        return crate::help::handle_mouse(state, mouse);
    }
    if state.active_screen == Screen::Output {
        return output_mouse(state, mouse);
    }
    if state.active_screen == Screen::ActivityList {
        let point = (mouse.column, mouse.row).into();
        let list_hit = state
            .background_list_hits
            .iter()
            .find(|(rect, _)| rect.contains(point))
            .map(|(_, id)| id.clone());
        if matches!(mouse.kind, MouseEventKind::Moved) {
            state.list_hover = list_hit.map(|key| crate::state::ListHover {
                screen: Screen::ActivityList,
                key,
            });
            return Vec::new();
        }
        if let MouseEventKind::Down(MouseButton::Left) = mouse.kind {
            if let Some(id) = list_hit {
                state.list_hover = Some(crate::state::ListHover {
                    screen: Screen::ActivityList,
                    key: id.clone(),
                });
                state.background_list_selected = Some(id);
                crate::activity::focus_background_list(state);
            } else if state
                .background_output_rect
                .is_some_and(|rect| rect.contains(point))
            {
                crate::activity::focus_background_output(state);
            }
        } else if matches!(
            mouse.kind,
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown
        ) {
            let delta = if mouse.kind == MouseEventKind::ScrollUp {
                -1
            } else {
                1
            };
            if state
                .background_list_rect
                .is_some_and(|rect| rect.contains(point))
            {
                crate::activity::focus_background_list(state);
                crate::activity::move_list_selection(state, delta);
            } else if state
                .background_output_rect
                .is_some_and(|rect| rect.contains(point))
            {
                crate::activity::focus_background_output(state);
                crate::activity::scroll_selected_output(state, delta * 3);
            }
        }
        return Vec::new();
    }
    if state.active_screen == Screen::Issue {
        let hit = state
            .issue_row_hits
            .iter()
            .find(|(row, x0, x1, _)| *row == mouse.row && (*x0..*x1).contains(&mouse.column))
            .cloned();
        match mouse.kind {
            MouseEventKind::Moved => {
                state.list_hover = hit.map(|(_, _, _, key)| crate::state::ListHover {
                    screen: Screen::Issue,
                    key,
                });
                return Vec::new();
            }
            MouseEventKind::Down(MouseButton::Left) => {
                if let Some((_, _, _, key)) = hit {
                    state.list_hover = Some(crate::state::ListHover {
                        screen: Screen::Issue,
                        key: key.clone(),
                    });
                    state.issue_selected = Some(key);
                    crate::issue::toggle_expanded(state);
                }
                return Vec::new();
            }
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => {
                // The page is a full viewport with a single scrollable body;
                // any wheel over it scrolls that body.
                let delta: isize = if mouse.kind == MouseEventKind::ScrollUp {
                    -3
                } else {
                    3
                };
                state.screen_scroll = if delta < 0 {
                    state.screen_scroll.saturating_sub(delta.unsigned_abs())
                } else {
                    state.screen_scroll.saturating_add(delta as usize)
                };
                return Vec::new();
            }
            _ => return Vec::new(),
        }
    }
    if state.active_screen != Screen::Conversation {
        return screen_mouse(state, mouse);
    }
    state.disarm_ctrlc();
    clear_quit_confirm_notification(state);

    let over_input = point_in_rect(mouse.column, mouse.row, state.input_rect);
    let over_conv = point_in_rect(mouse.column, mouse.row, state.conv.rect);
    let activity_hit = state
        .activity_hits
        .iter()
        .find(|(y, _)| *y == mouse.row)
        .map(|(_, id)| id.clone());
    // Each state-strip cell is its own target, published by the last paint as
    // the cell's painted range: the background indicator opens the jobs list,
    // the issue indicator opens the issue page, the plan indicator the plan.
    let background_hit = state
        .background_hit
        .is_some_and(|(row, x0, x1)| mouse.row == row && (x0..x1).contains(&mouse.column));
    let issue_hit = state
        .issue_hit
        .is_some_and(|(row, x0, x1)| mouse.row == row && (x0..x1).contains(&mouse.column));
    let plan_hit = state
        .plan_hit
        .is_some_and(|(row, x0, x1)| mouse.row == row && (x0..x1).contains(&mouse.column));
    let goal_hit = state
        .goal_hit
        .is_some_and(|(row, x0, x1)| mouse.row == row && (x0..x1).contains(&mouse.column));
    // A review card's whole painted row block opens its report. The durable
    // review id travels with the hit, so a moved card cannot open another.
    let review_hit = state
        .review_hits
        .iter()
        .find(|(row, x0, x1, _)| mouse.row == *row && (*x0..*x1).contains(&mouse.column))
        .map(|(_, _, _, id)| id.clone());
    let over_jump = point_in_rect(mouse.column, mouse.row, state.conv.scroll_bottom_rect);

    // 待发送 rows: hover reveals an item's actions; a click sends, deletes, or
    // selects it. Checked first — these rows are outside every other region.
    let pending_hit = state
        .pending_hits
        .iter()
        .find(|hit| hit.row == mouse.row)
        .copied();
    if matches!(mouse.kind, MouseEventKind::Moved) {
        state.pending_hover = pending_hit.and_then(|hit| hit.index);
        state
            .conv
            .reply_copy
            .observe_pointer(mouse.column, mouse.row);
        return Vec::new();
    }
    if let (MouseEventKind::Down(MouseButton::Left), Some(hit)) = (mouse.kind, pending_hit) {
        let on =
            |span: Option<(u16, u16)>| span.is_some_and(|(a, b)| (a..b).contains(&mouse.column));
        match hit.index {
            Some(index) if on(hit.send) => return submit::send_pending_input(state, index),
            Some(index) if on(hit.edit) => submit::edit_pending_input(state, index),
            Some(index) if on(hit.delete) => submit::delete_pending_input(state, index),
            Some(index) => {
                state.workbench_focus = WorkbenchFocus::Pending;
                state.pending_selected = index;
            }
            // "还有 N 条": step the window to the next hidden item.
            None => {
                state.workbench_focus = WorkbenchFocus::Pending;
                let n = state.pending_inputs.len().max(1);
                state.pending_selected = (state.pending_selected + 1) % n;
            }
        }
        return Vec::new();
    }

    // Welcome navigation reuses registered commands without consuming the draft.
    // Resolve against the exact layout used by
    // the conversation painter, including centering and scrolling.
    if over_conv
        && state.surface == SurfaceFocus::Main
        && matches!(mouse.kind, MouseEventKind::Down(MouseButton::Left))
        && crate::splash::conversation_is_empty(state)
        && let Some(pos) =
            crate::conversation::geometry::screen_to_content(state, mouse.column, mouse.row)
        && let Some(index) = crate::splash::action_at(
            state,
            crate::conversation::geometry::content_width(state),
            crate::conversation::geometry::viewport_height(state),
            pos.row,
            pos.col,
        )
    {
        return activate_welcome_action(state, index);
    }

    // A wheel over a record whose output does not fit scrolls THAT window and
    // stops there: the Conversation never moves underneath it, so the two
    // scroll surfaces cannot fight over one gesture.
    if over_conv
        && matches!(
            mouse.kind,
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown
        )
    {
        let delta = if mouse.kind == MouseEventKind::ScrollUp {
            -3
        } else {
            3
        };
        if shell_output::scroll_at_pointer(state, mouse.row, delta) {
            state.conv.summary_hover = None;
            state.workbench_focus = WorkbenchFocus::Conversation;
            interaction::clear_selection_drag(state);
            state.conv.selection.clear();
            return Vec::new();
        }
    }

    match mouse.kind {
        // Wheel scrolls Conversation (never over Input — keeps history focus).
        MouseEventKind::ScrollUp if over_conv || over_jump => {
            state.workbench_focus = WorkbenchFocus::Conversation;
            state.image_hover = None;
            state.sent_image_hover = None;
            interaction::clear_selection_drag(state);
            state.conv.selection.clear();
            interaction::scroll_by(state, -3);
        }
        MouseEventKind::ScrollDown if over_conv || over_jump => {
            state.workbench_focus = WorkbenchFocus::Conversation;
            state.image_hover = None;
            state.sent_image_hover = None;
            interaction::clear_selection_drag(state);
            state.conv.selection.clear();
            interaction::scroll_by(state, 3);
        }
        MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => {}
        MouseEventKind::Down(MouseButton::Left) => {
            state.conv.reply_copy.clear_focus();
            // Jump-to-bottom only when not mid-selection; badge is hidden during
            // an active selection so hit-testing is usually empty anyway.
            if over_jump && !state.conv.selection.is_active() {
                request_jump_to_bottom(state);
                interaction::clear_selection_drag(state);
                state.conv.selection.clear();
                return Vec::new();
            }
            if let Some(id) = activity_hit {
                state.workbench_focus = WorkbenchFocus::Activity;
                interaction::clear_selection_drag(state);
                state.conv.selection.clear();
                if matches!(id, crate::activity::ActivityId::Team) {
                    return open_team(state);
                }
                return crate::activity::open(state, id);
            }
            if background_hit {
                // An observational entry: opening the list is an index over
                // the runtime's records, and it cancels nothing.
                state.workbench_focus = WorkbenchFocus::Background;
                interaction::clear_selection_drag(state);
                state.conv.selection.clear();
                crate::activity::open_background_list(state);
                return Vec::new();
            }
            if issue_hit {
                interaction::clear_selection_drag(state);
                state.conv.selection.clear();
                screen_nav::open_issue_screen(state);
                return Vec::new();
            }
            if plan_hit {
                state.workbench_focus = WorkbenchFocus::Plan;
                interaction::clear_selection_drag(state);
                state.conv.selection.clear();
                screen_nav::open_plan_screen(state);
                return Vec::new();
            }
            if goal_hit {
                state.workbench_focus = WorkbenchFocus::Goal;
                interaction::clear_selection_drag(state);
                state.conv.selection.clear();
                screen_nav::open_goal_screen(state);
                return Vec::new();
            }
            if let Some(review_id) = review_hit {
                interaction::clear_selection_drag(state);
                state.conv.selection.clear();
                // A report already in the conversation folds in place. Only a
                // row without one falls back to the report page.
                if state.transcript.toggle_review_report(&review_id) {
                    return Vec::new();
                }
                return screen_nav::open_review_report(state, &review_id);
            }
            if over_input {
                state.shell_output_focus = None;
                state.workbench_focus = WorkbenchFocus::Input;
                interaction::clear_selection_drag(state);
                state.conv.selection.clear();
                return Vec::new();
            }
            if over_conv {
                if let Some(target) = state.conv.reply_copy.hit(mouse.column, mouse.row) {
                    interaction::clear_selection_drag(state);
                    state.conv.selection.clear();
                    return reply_copy::request(state, target);
                }
                state.workbench_focus = WorkbenchFocus::Conversation;
                // Pin the viewport exactly where it is painted so agent
                // streaming cannot yank us to the bottom AND the hit test
                // below maps against the same scroll the user is looking at.
                crate::conversation::pin_at_current_viewport(state);
                interaction::ensure_plain(state);
                // Policy over semantics: the interaction layer says WHAT is
                // under the cursor; this reducer decides what to do with it.
                // A disclosure row toggles exactly its group and never begins
                // a selection; Cmd/Ctrl+click opens a URL immediately (both
                // modifiers — macOS terminals often eat Cmd); a plain click
                // on a URL opens on release when the selection stayed empty
                // (see Up); anything else begins a selection.
                match interaction::hit_test(state, mouse.column, mouse.row) {
                    Hit::Receipt { item, call } => {
                        crate::conversation::build::toggle_span_receipt(state, item, call);
                        interaction::clear_selection_drag(state);
                        state.conv.selection.clear();
                        return Vec::new();
                    }
                    Hit::Command { item, call } => {
                        // Clicking a command row toggles its output. Stopping
                        // is the contextual `x` on the keyboard-focused row.
                        interaction::toggle_call(state, item, call);
                        state.conv.plain.clear();
                        state.conv.plain_layout.clear();
                        interaction::clear_selection_drag(state);
                        state.conv.selection.clear();
                        return Vec::new();
                    }
                    Hit::Disclosure { item } => {
                        // A historical plan row opens that exact plan's detail
                        // page. Its item index came from the same painted hit
                        // table as the lines, so a click cannot open a
                        // different plan than the one under the pointer.
                        if matches!(
                            state.transcript.items().get(item),
                            Some(crate::transcript::TranscriptItem::Plan(_))
                        ) {
                            interaction::clear_selection_drag(state);
                            state.conv.selection.clear();
                            state.workbench_focus = WorkbenchFocus::Plan;
                            screen_nav::open_historical_plan_screen(state, item);
                            return Vec::new();
                        }
                        // A running user shell's header reserves its rightmost
                        // cells for the clickable stop label. This is a stop,
                        // not a fold; the rest of the header still toggles.
                        let running = match state.transcript.items().get(item) {
                            Some(crate::transcript::TranscriptItem::UserShell(shell))
                                if shell.status == crate::transcript::UserShellStatus::Running =>
                            {
                                Some(shell.id.clone())
                            }
                            _ => None,
                        };
                        let stop_zone = crate::render::USER_SHELL_STOP_ZONE as u16;
                        let background_zone = unicode_width::UnicodeWidthStr::width(
                            format!(" · ↗ {}", state.t().user_shell_background).as_str(),
                        ) as u16;
                        let (on_background, on_stop) =
                            state.conv.rect.map_or((false, false), |(x, _, w, _)| {
                                let stop_start = x.saturating_add(w.saturating_sub(stop_zone));
                                let background_start = stop_start.saturating_sub(background_zone);
                                (
                                    mouse.column >= background_start && mouse.column < stop_start,
                                    mouse.column >= stop_start,
                                )
                            });
                        if let Some(execution_id) = running.clone().filter(|_| on_background) {
                            interaction::clear_selection_drag(state);
                            state.conv.selection.clear();
                            return vec![Effect::Send(ClientCommand::BackgroundUserShell {
                                session_id: state.session_id.clone(),
                                execution_id,
                            })];
                        }
                        if let Some(execution_id) = running.filter(|_| on_stop) {
                            interaction::clear_selection_drag(state);
                            state.conv.selection.clear();
                            return vec![Effect::Send(ClientCommand::CancelUserShell {
                                session_id: state.session_id.clone(),
                                execution_id,
                            })];
                        }
                        interaction::clear_selection_drag(state);
                        state.conv.selection.clear();
                        // A record whose complete capture lives on the
                        // windowed full-output page opens that page: the
                        // inline window is the bounded record, the page is the
                        // whole stream.
                        if let Some(effects) = open_output_view(state, item) {
                            return effects;
                        }
                        // A local command's record gives its output window the
                        // keyboard (↑/↓ scroll it, Esc releases). It has no
                        // fold to toggle and no second surface to open.
                        if matches!(
                            state.transcript.items().get(item),
                            Some(crate::transcript::TranscriptItem::UserShell(_))
                        ) {
                            shell_output::focus_item(state, item);
                            return Vec::new();
                        }
                        // Every other disclosure — a tool group — folds inline.
                        // One hit map, one interaction.
                        interaction::toggle_fold(state, item);
                        state.conv.plain.clear();
                        state.conv.plain_layout.clear();
                        return Vec::new();
                    }
                    Hit::Url { url, .. }
                        if mouse
                            .modifiers
                            .intersects(KeyModifiers::SUPER | KeyModifiers::CONTROL) =>
                    {
                        return open_url(state, &url);
                    }
                    Hit::Url { pos, .. } | Hit::Text(pos) => {
                        // A plain conversation click leaves any output window.
                        state.shell_output_focus = None;
                        state.conv.selection_last_mouse = Some((mouse.column, mouse.row));
                        interaction::update_selection_edge(state, mouse.column, mouse.row);
                        state.conv.selection.begin(pos);
                    }
                    Hit::Outside => {}
                }
            } else {
                state.workbench_focus = WorkbenchFocus::Input;
                interaction::clear_selection_drag(state);
                state.conv.selection.clear();
            }
        }
        MouseEventKind::Drag(MouseButton::Left) => {
            if !state.conv.selection.dragging {
                return Vec::new();
            }
            state.conv.selection_last_mouse = Some((mouse.column, mouse.row));
            interaction::update_selection_edge(state, mouse.column, mouse.row);
            interaction::ensure_plain(state);
            if let Some(pos) =
                crate::conversation::geometry::screen_to_content(state, mouse.column, mouse.row)
            {
                state.conv.selection.extend(pos);
            }
        }
        MouseEventKind::Up(MouseButton::Left) => {
            if state.conv.selection.dragging {
                // One last edge settle is not needed; stop continuous scroll.
                interaction::clear_selection_drag(state);
                state.conv.selection.finish();
                if state.conv.selection.is_empty() {
                    // Click without drag: open the URL under the cursor, if any.
                    interaction::ensure_plain(state);
                    if let Hit::Url { url, .. } =
                        interaction::hit_test(state, mouse.column, mouse.row)
                    {
                        return open_url(state, &url);
                    }
                } else {
                    interaction::ensure_plain(state);
                    let text = crate::selection::extract_selected_text_with_layout(
                        &state.conv.plain,
                        &state.conv.plain_layout,
                        &state.conv.selection,
                    );
                    match crate::selection::copy_to_clipboard(&text) {
                        Ok(receipt) if !text.is_empty() => {
                            let n = text.chars().count();
                            state.notification = Some(Notification {
                                level: NotificationLevel::Info,
                                message: clipboard_notice(&receipt, n, state.locale),
                            });
                        }
                        Ok(_) => {}
                        Err(e) => {
                            state.notification = Some(Notification {
                                level: NotificationLevel::Warning,
                                message: e,
                            });
                        }
                    }
                }
            }
        }
        _ => {}
    }
    Vec::new()
}

/// Content width of the full-output page at the current terminal size.
pub(crate) fn output_view_width(state: &AppState) -> usize {
    // The full-output page is a hosted card tab. Its index must be built for
    // the page body the renderer actually paints, not for the terminal minus a
    // plain Secondary padding: the card border, tabs and page gutter are also
    // part of the one geometry chain.
    let area = ratatui::layout::Rect {
        x: 0,
        y: 0,
        width: state.size.0,
        height: state.size.1,
    };
    let geom = crate::workspace::frame_geom(area, Screen::Output);
    let pad = crate::secondary::card_gutter(geom.content.width);
    let width = if geom.content == geom.popup {
        geom.content.width
    } else {
        geom.content.width.saturating_sub(pad.saturating_mul(2))
    };
    width.max(1) as usize
}

/// Ask the edge to (re)build the output index at the current width. The
/// previous index stays visible until the new one lands; a completion for an
/// older generation is discarded.
fn request_output_index(state: &mut AppState) -> Vec<Effect> {
    let width = output_view_width(state);
    let Some(view) = state.output_view.as_mut() else {
        return Vec::new();
    };
    if view
        .index
        .as_ref()
        .is_some_and(|index| index.width == width)
        && !view.loading
    {
        return Vec::new();
    }
    view.capture_anchor();
    view.loading = true;
    view.generation = view.generation.wrapping_add(1);
    let generation = view.generation;
    vec![Effect::LoadOutputIndex {
        source: view.source.clone(),
        width,
        generation,
    }]
}

/// Open the full-output page for a finished local command, when the output is
/// too large to belong inline. Returns `None` when the caller should perform
/// its normal fold instead.
fn open_output_view(state: &mut AppState, item: usize) -> Option<Vec<Effect>> {
    use crate::transcript::TranscriptItem;
    let (command, retained, truncated, full_output, meta) = match state.transcript.items().get(item)
    {
        Some(TranscriptItem::UserShell(shell)) if shell.needs_output_page() => (
            shell.command.clone(),
            shell.output.clone(),
            shell.output_truncated,
            shell.full_output.clone(),
            crate::output_view::OutputMeta {
                exit_code: shell.exit_code,
                duration_ms: shell.duration_ms,
                has_stderr: shell.output_marks.iter().any(|mark| mark.stderr),
            },
        ),
        _ => return None,
    };
    use crate::output_view::OutputCompleteness;
    let root = state.shell_output_root();
    let (source, completeness) = match full_output.as_deref() {
        Some(directory) => {
            match crate::output_view::Capture::open(
                std::path::Path::new(directory),
                root.as_deref(),
            ) {
                Ok(capture) => (capture.source(), OutputCompleteness::Complete),
                Err(_) => {
                    if truncated {
                        // The advertised complete capture is gone and the
                        // retained text lost bytes: never present the tail as
                        // the whole result.
                        state.notification = Some(Notification {
                            level: NotificationLevel::Warning,
                            message: state.t().output_capture_unavailable.to_string(),
                        });
                        return None;
                    }
                    // The capture is gone but the retained text is complete.
                    // Page it from memory and say the capture was unavailable.
                    (
                        crate::output_view::OutputSource::Memory(retained.clone().into()),
                        OutputCompleteness::CaptureUnavailable,
                    )
                }
            }
        }
        None if !truncated => (
            crate::output_view::OutputSource::Memory(retained.clone().into()),
            OutputCompleteness::Complete,
        ),
        None => {
            state.notification = Some(Notification {
                level: NotificationLevel::Warning,
                message: state.t().output_capture_unavailable.to_string(),
            });
            return None;
        }
    };
    // A viewer-backed block must not also be laid out inline: the whole point
    // is that the conversation keeps a bounded record.
    state.transcript.collapse_item_display(item);
    let width = output_view_width(state);
    let title = command.replace('\n', " ");
    let effect_source = source.clone();
    let mut view = crate::output_view::OutputView::new(source, title, width);
    view.completeness = completeness;
    view.meta = meta;
    view.generation = 1;
    state.output_view = Some(view);
    state.active_screen = Screen::Output;
    state.detail_return = Some(Screen::Conversation);
    state.screen_scroll = 0;
    state.conv.selection.clear();
    Some(vec![Effect::LoadOutputIndex {
        source: effect_source,
        width,
        generation: 1,
    }])
}

/// Key bindings for the full-output page.
pub(super) fn output_screen_key(state: &mut AppState, key: &KeyEvent) -> Vec<Effect> {
    if key.code == KeyCode::Esc {
        state.output_view = None;
        state.active_screen = Screen::Conversation;
        state.screen_scroll = 0;
        return Vec::new();
    }
    let Some(view) = state.output_view.as_mut() else {
        return Vec::new();
    };
    match key.code {
        KeyCode::Up | KeyCode::Char('k') => view.scroll_by(-1),
        KeyCode::Down | KeyCode::Char('j') => view.scroll_by(1),
        KeyCode::PageUp => view.scroll_page(-1),
        KeyCode::PageDown => view.scroll_page(1),
        KeyCode::Home | KeyCode::Char('g') => view.jump_to_top(),
        KeyCode::End | KeyCode::Char('G') => view.jump_to_bottom(),
        KeyCode::Char('y')
            if !key
                .modifiers
                .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
        {
            if view.selection.is_empty() {
                state.notification = Some(Notification {
                    level: NotificationLevel::Warning,
                    message: state.t().copy_selection_empty.to_string(),
                });
                return Vec::new();
            }
            if let Some(index) = view.index.clone() {
                let (start, end) = view.selection.range().expect("selection is not empty");
                return vec![Effect::CopyOutputSelection {
                    index,
                    source: view.source.clone(),
                    start: (start.row, start.col),
                    end: (end.row, end.col),
                }];
            }
        }
        KeyCode::Char('a')
            if !key
                .modifiers
                .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
        {
            let source = view.source.clone();
            return vec![Effect::CopyOutputAll { source }];
        }
        _ => {}
    }
    Vec::new()
}

/// Map a screen cell to a position inside the full-output page.
fn output_position(
    view: &crate::output_view::OutputView,
    col: u16,
    row: u16,
) -> Option<crate::selection::TextPos> {
    let (rx, ry, rw, rh) = view.rect?;
    if rw == 0 || rh == 0 {
        return None;
    }
    // Clamp the pointer to the body, exactly like the Conversation mapping.
    // A selection drag naturally runs past the right edge and into the two-row
    // scroll hot zone; rejecting those cells would drop the focus and copy an
    // empty selection.
    let col = col.clamp(rx, rx.saturating_add(rw.saturating_sub(1)));
    let row = row.clamp(ry, ry.saturating_add(rh.saturating_sub(1)));
    let local = row - ry;
    let screen_row = view.scroll.saturating_add(local as usize);
    if let Some(index) = &view.index
        && screen_row >= index.total_rows
    {
        return None;
    }
    Some(crate::selection::TextPos {
        row: screen_row,
        col: (col - rx) as usize,
    })
}

/// Mouse handling for the full-output page: wheel scrolls, drag selects, and
/// release copies the selection off the paint loop.
fn output_mouse(state: &mut AppState, mouse: MouseEvent) -> Vec<Effect> {
    let Some(view) = state.output_view.as_mut() else {
        return Vec::new();
    };
    match mouse.kind {
        MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => {
            let delta = if mouse.kind == MouseEventKind::ScrollUp {
                -3
            } else {
                3
            };
            view.scroll_by(delta);
            Vec::new()
        }
        MouseEventKind::Down(MouseButton::Left) => {
            if view.index.is_none() {
                return Vec::new();
            }
            let Some(pos) = output_position(view, mouse.column, mouse.row) else {
                return Vec::new();
            };
            view.selection.begin(pos);
            view.dragging = true;
            view.last_mouse = Some((mouse.column, mouse.row));
            update_output_edge(view, mouse.column, mouse.row);
            Vec::new()
        }
        MouseEventKind::Drag(MouseButton::Left) => {
            if !view.dragging {
                return Vec::new();
            }
            view.last_mouse = Some((mouse.column, mouse.row));
            if let Some(pos) = output_position(view, mouse.column, mouse.row) {
                view.selection.extend(pos);
            }
            update_output_edge(view, mouse.column, mouse.row);
            Vec::new()
        }
        MouseEventKind::Up(MouseButton::Left) => {
            if !view.dragging {
                return Vec::new();
            }
            view.dragging = false;
            view.edge_dir = 0;
            view.edge_streak = 0;
            view.selection.finish();
            if view.selection.is_empty() {
                return Vec::new();
            }
            let Some(index) = view.index.clone() else {
                return Vec::new();
            };
            let (start, end) = view.selection.range().expect("selection is not empty");
            vec![Effect::CopyOutputSelection {
                index,
                source: view.source.clone(),
                start: (start.row, start.col),
                end: (end.row, end.col),
            }]
        }
        _ => Vec::new(),
    }
}

fn update_output_edge(view: &mut crate::output_view::OutputView, col: u16, row: u16) {
    let Some((rx, ry, rw, rh)) = view.rect else {
        view.edge_dir = 0;
        return;
    };
    if rh == 0 || col < rx || col >= rx.saturating_add(rw) {
        view.edge_dir = 0;
        view.edge_streak = 0;
        return;
    }
    const EDGE: u16 = 2;
    let edge = EDGE.min(rh);
    let dir = if row <= ry.saturating_add(edge.saturating_sub(1)) {
        -1
    } else if row >= ry.saturating_add(rh.saturating_sub(edge)) {
        1
    } else {
        0
    };
    if dir == 0 {
        view.edge_dir = 0;
        view.edge_streak = 0;
    } else if view.edge_dir != dir {
        view.edge_dir = dir;
        view.edge_streak = 0;
    }
}

/// Edge auto-scroll while a full-output selection is dragged past the body.
fn output_selection_tick(state: &mut AppState) {
    let Some(view) = state.output_view.as_mut() else {
        return;
    };
    if !view.dragging || view.edge_dir == 0 {
        return;
    }
    let step = interaction::edge_scroll_step(view.edge_streak);
    view.edge_streak = view.edge_streak.saturating_add(1);
    view.scroll_by(isize::from(view.edge_dir) * step as isize);
    let Some((col, row)) = view.last_mouse else {
        return;
    };
    if let Some(pos) = output_position(view, col, row) {
        view.selection.extend(pos);
    }
}

/// Continuous edge scroll while the primary button is held in a hot zone.
fn handle_selection_tick(state: &mut AppState) -> Vec<Effect> {
    if state.active_screen == Screen::Output {
        output_selection_tick(state);
        return Vec::new();
    }
    if !state.conv.selection.dragging || state.conv.selection_edge_dir == 0 {
        return Vec::new();
    }
    let step = interaction::edge_scroll_step(state.conv.selection_edge_streak);
    state.conv.selection_edge_streak = state.conv.selection_edge_streak.saturating_add(1);
    let delta = i32::from(state.conv.selection_edge_dir) * step as i32;
    interaction::scroll_pinned_by(state, delta);
    interaction::ensure_plain(state);
    if let Some((col, row)) = state.conv.selection_last_mouse
        && let Some(pos) = crate::conversation::geometry::screen_to_content(state, col, row)
    {
        state.conv.selection.extend(pos);
    }
    Vec::new()
}

/// Queue opening `url` in the OS default browser (handled by the event loop).
fn open_url(state: &mut AppState, url: &str) -> Vec<Effect> {
    state.notification = Some(Notification {
        level: NotificationLevel::Info,
        message: format!("正在浏览器打开 {url}…"),
    });
    vec![Effect::OpenWebUrl(url.to_string())]
}

fn clipboard_notice(
    receipt: &crate::clipboard::CopyReceipt,
    count: usize,
    locale: crate::i18n::Locale,
) -> String {
    use crate::clipboard::{ClipboardRoute, Delivery};
    let routes = receipt
        .routes
        .iter()
        .map(|route| match route {
            ClipboardRoute::Native => "native",
            ClipboardRoute::Tmux => "tmux buffer",
            ClipboardRoute::Osc52 => "OSC52",
        })
        .collect::<Vec<_>>()
        .join(" + ");
    let mut message = match (receipt.delivery, locale) {
        (Delivery::VerifiedNative, crate::i18n::Locale::Zh) => {
            format!("已复制 {count} 字符（本机剪贴板回读已验证）")
        }
        (Delivery::VerifiedNative, crate::i18n::Locale::En) => {
            format!("Copied {count} characters (local clipboard readback verified)")
        }
        (Delivery::SentUnverified, crate::i18n::Locale::Zh) => {
            format!("已发送 {count} 字符到 {routes}；本机剪贴板未验证")
        }
        (Delivery::SentUnverified, crate::i18n::Locale::En) => {
            format!("Sent {count} characters via {routes}; local clipboard unverified")
        }
    };
    if !receipt.failures.is_empty() {
        message.push_str(" · ");
        message.push_str(&receipt.failures.join("; "));
    }
    message
}

/// Approval and clarification occupy the composer slot and leave the
/// conversation visible above them. Page keys, and a wheel over that
/// viewport, still scroll it. Every other overlay keeps the keys and the wheel.
fn conversation_scroll_reaches_through(state: &AppState) -> bool {
    state.surface == SurfaceFocus::Main
        && state.active_screen == Screen::Conversation
        && matches!(
            state.overlay,
            Some(Overlay::Approval(_) | Overlay::Clarification(_))
        )
}

fn point_in_rect(x: u16, y: u16, rect: Option<(u16, u16, u16, u16)>) -> bool {
    let Some((rx, ry, rw, rh)) = rect else {
        return false;
    };
    x >= rx && y >= ry && x < rx.saturating_add(rw) && y < ry.saturating_add(rh)
}

/// Welcome entries use the same busy/availability gate as typed commands.
/// This path never takes, replaces, or submits the user's composer contents.
fn activate_welcome_action(state: &mut AppState, index: usize) -> Vec<Effect> {
    if state.active_screen != Screen::Conversation
        || state.surface != SurfaceFocus::Main
        || state.overlay.is_some()
        || state.history_search.is_some()
        || state.update.is_some()
        || !crate::splash::conversation_is_empty(state)
    {
        return Vec::new();
    }
    let Some(command) = crate::splash::action_command(index) else {
        return Vec::new();
    };
    submit::handle_slash(state, command)
}

fn handle_key(state: &mut AppState, key: KeyEvent) -> Vec<Effect> {
    // Only react to presses (Windows also emits Release/Repeat).
    if key.kind == KeyEventKind::Release {
        return Vec::new();
    }

    if crate::image_preview::gallery::key(state, key) {
        return Vec::new();
    }
    // Detach from a mismatched runtime without asking it to inspect or stop
    // work. The normal run-loop exit persists the main composer.
    if key.code == KeyCode::Char('q')
        && key.modifiers == KeyModifiers::CONTROL
        && state.surface == SurfaceFocus::Main
        && state.link_status.build_mismatch()
        && state.runtime_outlives_client
        && state.running_user_shell().is_none()
    {
        state.running = false;
        return Vec::new();
    }

    // The side thread owns its own keys. `Esc` is navigation back to Main and
    // `Ctrl+C` stops only the side answer — both are consumed here, before the
    // overlay gate and before the main cancel path, so one keystroke can never
    // act on two surfaces. This is the whole reason `/btw` needs a surface:
    // without it, Esc/Ctrl+C fell through to the main run's cancellation.
    if state.surface == crate::btw::SurfaceFocus::Btw {
        if key.code == KeyCode::Esc {
            leave_btw(state);
            return Vec::new();
        }
        if is_ctrl_c(&key) {
            return cancel_btw_answer(state);
        }
        if key.code == KeyCode::Enter && !key.modifiers.contains(KeyModifiers::CONTROL) {
            return submit_btw(state);
        }
    }

    // An open overlay captures all key input. On the side thread it does not:
    // a main approval belongs to the main surface and waits for the user to
    // return, shown there only as live status in the header.
    // A modal surface owns the keys it answers with — not the ones the reader
    // uses to look at what it is asking about. An approval or a clarification
    // on the conversation screen leaves the page keys to that conversation, so
    // the prompt never hides the context it is asking about. Arrows stay with
    // the prompt: they move its cursor.
    //
    // Scoped on purpose: on any other screen the overlay is painted over the
    // whole surface, and letting a page key through would scroll rows the user
    // cannot see. Other overlays (pickers) keep the page keys too.
    if state.overlay.is_some()
        && state.surface == SurfaceFocus::Main
        && !(conversation_scroll_reaches_through(state)
            && matches!(key.code, KeyCode::PageUp | KeyCode::PageDown))
    {
        // A modal owns the keys and the composer slot; a candidate menu
        // underneath it would be stale the moment the modal closes.
        state.completion.reset_on_edit();
        return handle_overlay_key(state, key);
    }

    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    let btw = state.surface == crate::btw::SurfaceFocus::Btw;
    if !btw && let Some(effects) = crate::pending_steer::key(state, key) {
        return effects;
    }

    if !btw
        && alt
        && !ctrl
        && state.active_screen == Screen::Conversation
        && state.history_search.is_none()
        && state.workbench_focus == WorkbenchFocus::Input
        && crate::splash::conversation_is_empty(state)
        && let KeyCode::Char(digit @ '1'..='3') = key.code
    {
        return activate_welcome_action(state, digit as usize - '1' as usize);
    }

    // Windows Terminal handles Ctrl+V/Shift+Insert itself. In a native console
    // app that path turns every newline into Enter and replaces non-BMP text
    // with '?', so multi-line or emoji pastes cannot reach the composer as one
    // payload. Alt+V is passed through and reads the real Unicode clipboard.
    if cfg!(windows)
        && alt
        && !ctrl
        && key.code == KeyCode::Char('v')
        && state.active_screen == Screen::Conversation
        && state.workbench_focus == WorkbenchFocus::Input
        && state.history_search.is_none()
        && state.update.is_none()
        && state.overlay.is_none()
    {
        state.disarm_ctrlc();
        clear_quit_confirm_notification(state);
        if let Some(text) = read_clipboard_text()
            && !text.is_empty()
        {
            let mut effects = shell::insert_text(state, &text, true);
            effects.extend(request_file_candidates(state));
            return effects;
        }
        return Vec::new();
    }

    if !btw && let Some(mut search) = state.history_search.take() {
        if is_ctrl_c(&key) {
            state.disarm_ctrlc();
            return Vec::new();
        }
        let accepted = key.code == KeyCode::Enter;
        if !search.handle_key(key, &mut state.composer) {
            state.history_search = Some(search);
        } else if accepted {
            touch_slash_filter(state);
        }
        state.disarm_ctrlc();
        return Vec::new();
    }
    if !btw
        && ctrl
        && key.code == KeyCode::Char('r')
        && state.active_screen == Screen::Conversation
        && state.workbench_focus == WorkbenchFocus::Input
        && state.update.is_none()
    {
        state.history_search = Some(crate::history_search::HistorySearch::default());
        state.disarm_ctrlc();
        return Vec::new();
    }
    if state.active_screen == Screen::Conversation
        && state.workbench_focus == WorkbenchFocus::Input
        && ((ctrl && matches!(key.code, KeyCode::Char('z' | 'Z' | 'y')))
            || (alt && key.code == KeyCode::Char('z')))
    {
        state.composer.apply_editing_key(key);
        touch_slash_filter(state);
        return request_file_candidates(state);
    }

    // A finished `/update` panel is the narrowest thing on screen: Esc closes
    // it before anything else. While the update is still in flight there is
    // nothing to dismiss, so Esc falls through as usual.
    if key.code == KeyCode::Esc && state.update.as_ref().is_some_and(|view| view.is_terminal()) {
        state.update = None;
        state.notification = None;
        return Vec::new();
    }

    // Ctrl+C is the one key that reads (and advances) the escalation state.
    if is_ctrl_c(&key) {
        return handle_ctrl_c(state);
    }
    // Any intentional user key disarms a pending Ctrl+C. Some terminals also
    // emit non-printing control events around Ctrl+C; those should not consume
    // the confirmation window. Esc while busy is exempt: it drives the same
    // cancel → force-cancel escalation, so disarming would strand it on step one.
    if should_disarm_ctrlc(&key) && !(matches!(key.code, KeyCode::Esc) && state.is_busy()) {
        state.disarm_ctrlc();
        clear_quit_confirm_notification(state);
    }

    // `Ctrl+X Ctrl+E` opens $EDITOR on the draft (readline's binding, which
    // every other agent CLI inherited). The chord is spent by whatever key
    // follows, so a stray Ctrl+X never swallows the next keystroke's meaning.
    let editor_chord = std::mem::take(&mut state.editor_chord_armed);
    if ctrl && matches!(key.code, KeyCode::Char('x')) {
        state.editor_chord_armed = true;
        return Vec::new();
    }
    if editor_chord && ctrl && matches!(key.code, KeyCode::Char('e')) {
        return open_external_editor(state);
    }

    // Ctrl+<key> screen toggles work from anywhere (spec §57).
    if ctrl {
        match key.code {
            KeyCode::Char('t') => return toggle_screen(state, Screen::Tools),
            KeyCode::Char('d') => return open_diff_screen(state),
            KeyCode::Char('s') => return open_sessions_screen(state),
            KeyCode::Char('o') => {
                toggle_current_expand(state);
                return Vec::new();
            }
            // Bracketed paste cannot carry image bytes, and many terminals send
            // nothing at all for Cmd+V on an image, so the clipboard image has
            // its own key rather than a command.
            KeyCode::Char('v') if !btw => {
                return vec![Effect::Send(ClientCommand::AddClipboardImage {
                    session_id: state.session_id.clone(),
                })];
            }
            // Jump back to the live edge after scrolling native history
            // (Approach A). Ctrl+End and Ctrl+↓ — the latter is easier on macOS.
            KeyCode::End | KeyCode::Down => {
                request_jump_to_bottom(state);
                return Vec::new();
            }
            // Ctrl+G: jump to where the current/last Final answer starts.
            // A long answer buries its own opening; page-back is the only trip
            // back to it otherwise.
            KeyCode::Char('g') if !btw => {
                request_jump_to_final(state);
                return Vec::new();
            }
            _ => {}
        }
    }

    // An open completion menu owns its keys before the global focus/permission
    // bindings: Tab accepts (never completes the permission cycle), Enter
    // accepts (never sends the command), Shift+Tab steps back one row.
    if let Some(effects) = shell::handle_menu_key(state, key) {
        return effects;
    }

    // A focused output window owns its reading keys, exactly like the
    // background console owns them on its page. Esc releases the window before
    // anything else can read it. Typing, Tab and a click elsewhere release it
    // too, so ordinary input is never captured by a stale focus.
    if state.active_screen == Screen::Conversation && state.shell_output_focus.is_some() && !btw {
        let consumed = match key.code {
            KeyCode::Esc => {
                shell_output::release(state);
                true
            }
            KeyCode::Up => shell_output::scroll_focused(state, -1),
            KeyCode::Down => shell_output::scroll_focused(state, 1),
            KeyCode::PageUp => shell_output::page_focused(state, -1),
            KeyCode::PageDown => shell_output::page_focused(state, 1),
            KeyCode::Home => shell_output::edge_focused(state, true),
            KeyCode::End => shell_output::edge_focused(state, false),
            _ => false,
        };
        if consumed {
            return Vec::new();
        }
    }

    // Ctrl+B moves exactly the running foreground user shell to the background
    // registry. It is contextual: with no foreground shell it falls through to
    // the existing keymap, so tmux's prefix and every other binding are
    // untouched. The mouse control is the non-keyboard path.
    if !btw
        && ctrl
        && matches!(key.code, KeyCode::Char('b'))
        && let Some(shell) = state.running_user_shell()
    {
        let execution_id = shell.id.clone();
        return vec![Effect::Send(ClientCommand::BackgroundUserShell {
            session_id: state.session_id.clone(),
            execution_id,
        })];
    }

    // Shift+Tab cycles the permission profile from anywhere — the one binding
    // every terminal coding agent shares, so muscle memory carries over.
    // Some terminals report it as Tab+SHIFT rather than BackTab. Not on the
    // side thread: changing the main run's permission profile is exactly the
    // authority a side conversation must not have.
    if !btw
        && (matches!(key.code, KeyCode::BackTab)
            || (matches!(key.code, KeyCode::Tab) && key.modifiers.contains(KeyModifiers::SHIFT)))
    {
        // An active Bot form must not change the conversation permission.
        if matches!(
            state.active_screen,
            Screen::Bots | Screen::BotTasks | Screen::BotWorkers | Screen::BotAutomations
        ) && !crate::workspace::nav_free(state)
        {
            return handle_screen_key(state, KeyEvent::new(KeyCode::BackTab, KeyModifiers::NONE));
        }
        return cycle_permission_profile(state);
    }

    // Ctrl+P opens the global Bots directory without consuming the composer
    // draft, so the P (project) and C (Group conversation) pickers can switch
    // execution context while the unsent draft stays with its owning session.
    if !btw
        && ctrl
        && matches!(key.code, KeyCode::Char('p'))
        && state.active_screen == Screen::Conversation
    {
        return crate::bots::open(state);
    }

    // Non-conversation screens handle their own navigation.
    if state.active_screen != Screen::Conversation {
        return handle_screen_key(state, key);
    }

    // Whether the slash-command popup is showing (drives Up/Down/Tab/Enter/Esc).
    // The side thread is a plain conversation: no slash popups, no completions,
    // no next-step ghost.
    let popup_len = if btw || state.steer.edit.is_some() {
        0
    } else {
        crate::screen::visible_slash_popup(state)
            .len()
            .max(crate::screen::visible_file_popup(state).len())
    };
    let file_popup_len = if btw || state.steer.edit.is_some() {
        0
    } else {
        crate::screen::visible_file_popup(state).len()
    };
    if popup_len > 0 {
        state.slash_selected = state.slash_selected.min(popup_len - 1);
    } else {
        state.slash_selected = 0;
    }

    // Shell Mode's mode marker is a mode, not text: `!` on an empty Normal
    // composer enters it, and Esc/Backspace on an empty Shell composer leaves
    // it. Both are checked before the ordinary edit/busy arms.
    if !btw
        && state.active_screen == Screen::Conversation
        && state.overlay.is_none()
        && state.steer.edit.is_none()
    {
        // Typing claims Input focus, so `!` does the same on any region.
        if state.input_mode == crate::shell_mode::InputMode::Normal
            && state.composer.is_empty()
            && !ctrl
            && !alt
            && key.code == KeyCode::Char('!')
        {
            state.workbench_focus = WorkbenchFocus::Input;
            shell::enter(state);
            return Vec::new();
        }
        // Leaving the mode is an editing action: it belongs to the composer,
        // not to a focused list where Esc/Backspace mean something else.
        if state.workbench_focus == WorkbenchFocus::Input
            && state.input_mode == crate::shell_mode::InputMode::Shell
            && state.composer.is_empty()
            && matches!(
                key.code,
                KeyCode::Esc
                    | KeyCode::Backspace
                    | KeyCode::Char('\u{8}')
                    | KeyCode::Char('\u{7f}')
            )
        {
            shell::exit(state);
            state.notification = None;
            return Vec::new();
        }
    }

    let focused_reply = if !btw && state.workbench_focus == WorkbenchFocus::Conversation {
        state.conv.reply_copy.focused()
    } else {
        None
    };
    match key.code {
        // Side thread: its own conversation scrolls with the shared scroll keys;
        // an empty composer means the user is reading, not editing.
        KeyCode::PageUp if btw => {
            state.btw.scroll = state.btw.scroll.saturating_add(5);
        }
        KeyCode::PageDown if btw => {
            state.btw.scroll = state.btw.scroll.saturating_sub(5);
        }
        KeyCode::Up if btw && state.composer.is_empty() => {
            state.btw.scroll = state.btw.scroll.saturating_add(1);
        }
        KeyCode::Down if btw && state.composer.is_empty() => {
            state.btw.scroll = state.btw.scroll.saturating_sub(1);
        }
        // 待发送 focus: ↑/↓ choose an item, Enter sends it, Delete/Backspace
        // deletes it, e edits it, Esc goes back to the composer. Typing claims Input.
        KeyCode::Up if state.workbench_focus == WorkbenchFocus::Pending => {
            state.pending_selected = state.pending_selected.saturating_sub(1);
        }
        KeyCode::Down if state.workbench_focus == WorkbenchFocus::Pending => {
            state.pending_selected =
                (state.pending_selected + 1).min(state.pending_inputs.len().saturating_sub(1));
        }
        KeyCode::Enter if state.workbench_focus == WorkbenchFocus::Pending => {
            return submit::send_pending_input(state, state.pending_selected);
        }
        KeyCode::Char('e')
            if state.workbench_focus == WorkbenchFocus::Pending && !ctrl && !alt && !btw =>
        {
            submit::edit_pending_input(state, state.pending_selected);
        }
        KeyCode::Delete | KeyCode::Backspace
            if state.workbench_focus == WorkbenchFocus::Pending =>
        {
            submit::delete_pending_input(state, state.pending_selected);
        }
        KeyCode::Esc if state.workbench_focus == WorkbenchFocus::Pending => {
            state.workbench_focus = WorkbenchFocus::Input;
        }
        // Multi-line input: Ctrl+J (below) and Alt/Opt+Enter. Shell commands
        // may span lines; no new global Enter binding is introduced.
        KeyCode::Enter if ctrl || alt => {
            state.composer.newline();
            touch_slash_filter(state);
        }
        // With the popup open, Enter on a partial command only completes the
        // highlighted row. Requiring a second Enter to execute avoids opening a
        // picker accidentally while the user is still narrowing `/m` or `/mod`.
        // A fully typed command still executes immediately; when it is also a
        // prefix of another command, run exactly what was typed (e.g. `/mode`
        // rather than the highlighted `/model`).
        KeyCode::Enter if file_popup_len > 0 => {
            complete_file_mention(state);
        }
        KeyCode::Enter if popup_len > 0 => {
            let text = state.composer.text();
            let token = text.split_whitespace().next().unwrap_or(text);
            // Primary or alias counts as exact so `/mode` runs permission,
            // not the highlighted `/model` completion. An exact Skill name
            // is the same contract: the typed `/deploy` runs, a partial
            // `/dep` only completes.
            let exact = crate::screen::is_exact_slash_or_skill_token(state, token);
            if !exact {
                complete_slash(state);
                return Vec::new();
            }
            return submit(state);
        }
        KeyCode::Enter if focused_reply.is_some() => {
            return reply_copy::request(state, focused_reply.expect("checked above"));
        }
        KeyCode::Esc if focused_reply.is_some() && !state.is_busy() => {
            state.conv.reply_copy.clear_focus();
        }
        KeyCode::Enter if state.workbench_focus == WorkbenchFocus::Activity => {
            return crate::activity::open_selected(state);
        }
        KeyCode::Enter if state.workbench_focus == WorkbenchFocus::Plan => {
            screen_nav::open_plan_screen(state);
            return Vec::new();
        }
        KeyCode::Enter if state.workbench_focus == WorkbenchFocus::Goal => {
            screen_nav::open_goal_screen(state);
            return Vec::new();
        }
        // Background focus: Enter opens the aggregated jobs list, the index
        // over the runtime's background records.
        KeyCode::Enter if state.workbench_focus == WorkbenchFocus::Background => {
            crate::activity::open_background_list(state);
            return Vec::new();
        }
        // Command focus: Enter toggles the focused command's output, exactly
        // as clicking its row does.
        KeyCode::Enter if state.workbench_focus == WorkbenchFocus::Command => {
            return toggle_selected_command(state);
        }
        // `x` stops exactly the focused running command — never "the latest
        // one" and never the whole turn. Only bound while the Command focus
        // owns the keys, so plain typing is unaffected elsewhere.
        KeyCode::Char('x')
            if !ctrl
                && !alt
                && popup_len == 0
                && state.workbench_focus == WorkbenchFocus::Command =>
        {
            return stop_selected_command(state);
        }
        // Conversation focus while reading history: Enter = jump to live edge.
        KeyCode::Enter
            if state.workbench_focus == WorkbenchFocus::Conversation && !state.conv.auto_scroll =>
        {
            request_jump_to_bottom(state);
        }
        KeyCode::Enter => {
            state.workbench_focus = WorkbenchFocus::Input;
            return submit(state);
        }
        KeyCode::Char('j') if ctrl => {
            state.composer.newline();
            touch_slash_filter(state);
        }
        KeyCode::Char('\n') => {
            state.composer.newline();
            touch_slash_filter(state);
        }
        KeyCode::Char('a') if ctrl => state.composer.move_to_line_start(),
        KeyCode::Char('\u{1}') => state.composer.move_to_line_start(),
        KeyCode::Char('e') if ctrl => state.composer.move_to_line_end(),
        KeyCode::Char('\u{5}') => state.composer.move_to_line_end(),
        KeyCode::Char('u') if ctrl => {
            state.composer.kill_to_line_start();
            touch_slash_filter(state);
        }
        KeyCode::Char('\u{15}') => {
            state.composer.kill_to_line_start();
            touch_slash_filter(state);
        }
        KeyCode::Char('k') if ctrl => {
            state.composer.kill_to_line_end();
            touch_slash_filter(state);
        }
        KeyCode::Char('\u{b}') => {
            state.composer.kill_to_line_end();
            touch_slash_filter(state);
        }
        KeyCode::Char('w') if ctrl => {
            state.composer.delete_word_back();
            touch_slash_filter(state);
        }
        KeyCode::Char('\u{17}') => {
            state.composer.delete_word_back();
            touch_slash_filter(state);
        }
        // Ctrl+? (and Ctrl+/) open Help — low-frequency bindings live there.
        // A terminal without the Kitty keyboard protocol sends 0x1F for both,
        // which crossterm reports as Ctrl+7: without that arm the shortcut the
        // footer advertises did nothing in Terminal.app, iTerm or tmux.
        KeyCode::Char('?') | KeyCode::Char('/') | KeyCode::Char('7') if ctrl => {
            return toggle_screen(state, Screen::Help);
        }
        // Shell Mode Tab is deterministic completion, only while the composer
        // owns the input and the text is non-empty. With the menu open, Tab
        // was consumed above (accept). Shift+Tab still cycles permission.
        KeyCode::Tab
            if state.input_mode == crate::shell_mode::InputMode::Shell
                && state.workbench_focus == WorkbenchFocus::Input
                && !btw
                && !state.composer.is_empty() =>
        {
            return shell::request_tab(state, true);
        }
        KeyCode::Tab if file_popup_len > 0 => complete_file_mention(state),
        KeyCode::Tab if popup_len > 0 => complete_slash(state),
        // A visible next-step ghost claims Tab before focus switching: the
        // suggestion becomes real text and nothing is sent. Enter still has to
        // be pressed. Shift+Tab is untouched — it cycles permissions above.
        KeyCode::Tab if crate::suggestion::is_visible(state) && !btw => {
            crate::suggestion::accept(state);
            touch_slash_filter(state);
        }
        // A typed message while a turn runs: Tab is the explicit "process
        // after this task" lane. Ordinary Enter hands the same text to the
        // running task instead. Completion and the ghost already claimed
        // their cases above; an empty composer still cycles focus below.
        KeyCode::Tab
            if !btw
                && state.is_busy()
                && state.workbench_focus == WorkbenchFocus::Input
                && (!state.composer.is_empty() || !state.pending_attachments.is_empty()) =>
        {
            return submit::queue_for_after_turn(state);
        }
        // No completion popup and no ghost: Tab cycles the workbench regions.
        // A live running command earns a stop right after the transcript's
        // scroll, so the contextual `x` is reachable without the mouse.
        KeyCode::Tab if !btw => {
            if state.workbench_focus == WorkbenchFocus::Conversation
                && state.conv.reply_copy.advance_focus()
            {
                return Vec::new();
            }
            // Tab moves the workbench focus; an output window's reading keys
            // belong to the record and are released with it.
            state.shell_output_focus = None;
            state.workbench_focus = match state.workbench_focus {
                // 待发送 sits right above the composer, so it is the next stop.
                WorkbenchFocus::Input if !state.pending_inputs.is_empty() => {
                    state.pending_selected =
                        state.pending_selected.min(state.pending_inputs.len() - 1);
                    WorkbenchFocus::Pending
                }
                WorkbenchFocus::Input => WorkbenchFocus::Conversation,
                WorkbenchFocus::Conversation => {
                    if crate::active_goal::has_visible_goal(state) {
                        WorkbenchFocus::Goal
                    } else if plan_indicator_visible(state) {
                        WorkbenchFocus::Plan
                    } else if !state.stoppable_commands().is_empty() {
                        ensure_command_selection(state);
                        WorkbenchFocus::Command
                    } else {
                        ensure_activity_focus(state)
                    }
                }
                WorkbenchFocus::Goal => {
                    if plan_indicator_visible(state) {
                        WorkbenchFocus::Plan
                    } else if !state.stoppable_commands().is_empty() {
                        ensure_command_selection(state);
                        WorkbenchFocus::Command
                    } else {
                        ensure_activity_focus(state)
                    }
                }
                WorkbenchFocus::Plan => {
                    if !state.stoppable_commands().is_empty() {
                        ensure_command_selection(state);
                        WorkbenchFocus::Command
                    } else {
                        ensure_activity_focus(state)
                    }
                }
                WorkbenchFocus::Command => ensure_activity_focus(state),
                WorkbenchFocus::Activity => {
                    if crate::activity::running_background_count(state) > 0 {
                        WorkbenchFocus::Background
                    } else {
                        WorkbenchFocus::Input
                    }
                }
                WorkbenchFocus::Background => WorkbenchFocus::Input,
                WorkbenchFocus::Pending => WorkbenchFocus::Conversation,
            };
        }
        // macOS terminals with "Option as Meta" encode Option+←/→ as the
        // readline backward-word/forward-word sequences ESC b / ESC f, which
        // crossterm decodes as Alt+b / Alt+f. Recognize both those Meta-encoded
        // forms and the CSI-modifier form (Alt+←/→), before the generic Char
        // arm, so a Meta-encoded arrow can never fall through to InsertChar.
        KeyCode::Char('b') if alt => state.composer.move_word_left(),
        KeyCode::Char('f') if alt => state.composer.move_word_right(),
        KeyCode::Left if alt => state.composer.move_word_left(),
        KeyCode::Right if alt => state.composer.move_word_right(),
        KeyCode::Char(c) if !ctrl && !c.is_control() => {
            // Typing always claims Input focus.
            state.workbench_focus = WorkbenchFocus::Input;
            state.composer.insert_char(c);
            touch_slash_filter(state);
            return request_file_candidates(state);
        }
        // Alt+Backspace is word-delete everywhere else in a terminal; honoring
        // that beats overloading it for attachments.
        KeyCode::Backspace if alt => {
            state.composer.delete_word_back();
            touch_slash_filter(state);
        }
        KeyCode::Backspace | KeyCode::Char('\u{8}') | KeyCode::Char('\u{7f}') => {
            // An image is `[图片 #N]` in the sentence now, so Backspace over
            // one removes that image — the composer treats the token as one
            // unit, and `reconcile_images` drops what it named.
            state.composer.backspace();
            touch_slash_filter(state);
        }
        KeyCode::Delete => {
            state.composer.delete();
            touch_slash_filter(state);
        }
        // With the popup open, Up/Down move the highlight instead of the cursor.
        KeyCode::Up if popup_len > 0 => {
            state.slash_selected = state.slash_selected.saturating_sub(1);
        }
        KeyCode::Down if popup_len > 0 => {
            state.slash_selected = (state.slash_selected + 1).min(popup_len - 1);
        }
        // Shift+↑/↓: jump between user turns without touching the composer draft.
        KeyCode::Up if key.modifiers.contains(KeyModifiers::SHIFT) && !btw => {
            navigate_user_turn(state, -1);
        }
        KeyCode::Down if key.modifiers.contains(KeyModifiers::SHIFT) && !btw => {
            navigate_user_turn(state, 1);
        }
        KeyCode::Left => state.composer.move_left(),
        // A visible next-step ghost claims `→` exactly like Tab: `accept` is the
        // one function that turns it into real text, so the two keys can never
        // produce different edits. This arm sits above the plain caret move and
        // below Alt+→, which stays readline word motion. Popups, overlays and
        // history browse are already decided above, and `is_visible` refuses
        // any state where the ghost is not painted — so the fallback is always
        // the ordinary grapheme step.
        KeyCode::Right if !btw && crate::suggestion::is_visible(state) => {
            crate::suggestion::accept(state);
            touch_slash_filter(state);
        }
        KeyCode::Right => state.composer.move_right(),
        KeyCode::Home => state.composer.move_to_line_start(),
        // Empty composer: End jumps to the live bottom (Approach A). With text,
        // End stays "end of line" so multi-line editing is unchanged.
        KeyCode::End if state.composer.is_empty() && !btw => {
            request_jump_to_bottom(state);
        }
        KeyCode::End => state.composer.move_to_line_end(),
        // PageUp/PageDown always scroll Conversation (and pin auto-scroll off).
        KeyCode::PageUp => {
            state.workbench_focus = WorkbenchFocus::Conversation;
            interaction::scroll_by(state, -(state.size.1 as i32 / 2).max(1));
        }
        KeyCode::PageDown => {
            state.workbench_focus = WorkbenchFocus::Conversation;
            interaction::scroll_by(state, (state.size.1 as i32 / 2).max(1));
        }
        KeyCode::Up if state.workbench_focus == WorkbenchFocus::Activity && popup_len == 0 => {
            crate::activity::select_delta(state, -1);
        }
        KeyCode::Down if state.workbench_focus == WorkbenchFocus::Activity && popup_len == 0 => {
            crate::activity::select_delta(state, 1);
        }
        KeyCode::Up if state.workbench_focus == WorkbenchFocus::Command && popup_len == 0 => {
            select_command_delta(state, -1);
        }
        KeyCode::Down if state.workbench_focus == WorkbenchFocus::Command && popup_len == 0 => {
            select_command_delta(state, 1);
        }
        // Conversation focus: ↑/↓ scroll the viewport only.
        KeyCode::Up if state.workbench_focus == WorkbenchFocus::Conversation && popup_len == 0 => {
            interaction::scroll_by(state, -1);
        }
        KeyCode::Down
            if state.workbench_focus == WorkbenchFocus::Conversation && popup_len == 0 =>
        {
            interaction::scroll_by(state, 1);
        }
        // Input focus: ↑/↓ = history only (never steal for conversation scroll).
        KeyCode::Up if popup_len == 0 => {
            let was_browsing = state.composer.is_browsing_history();
            if !was_browsing {
                state.history_mode = state.input_mode;
            }
            state.composer.up();
            shell::after_history_move(state, was_browsing);
            dismiss_suggestion_on_history_browse(state);
        }
        KeyCode::Down if popup_len == 0 => {
            let was_browsing = state.composer.is_browsing_history();
            if !was_browsing {
                state.history_mode = state.input_mode;
            }
            state.composer.down();
            shell::after_history_move(state, was_browsing);
            dismiss_suggestion_on_history_browse(state);
        }
        KeyCode::Char('a') if !ctrl && state.composer.is_empty() && !btw => {
            // Toggle collaboration surface density when not typing — the
            // same convention as `p` for the plan dock.
            state.collaboration_collapsed = !state.collaboration_collapsed;
        }
        // Esc priority: slash popup → turn-nav → interrupt → finished 旁问 card
        // → notice. Dismissing a popup or leaving turn review is a *narrower*
        // undo than killing the turn, so those win while they are on screen.
        KeyCode::Esc if popup_len > 0 => {
            state.slash_popup_dismissed = true;
            state.slash_selected = 0;
            state.notification = None;
        }
        KeyCode::Esc if state.turn_nav.is_some() => {
            state.turn_nav = None;
            state.notification = Some(Notification {
                level: NotificationLevel::Info,
                message: state.t().turn_nav_live.to_string(),
            });
        }
        // Dismissing the next-step ghost is the narrowest undo on this screen,
        // so it wins while it is showing — and it does nothing else.
        KeyCode::Esc if crate::suggestion::is_visible(state) && !btw => {
            crate::suggestion::dismiss(state);
        }
        // Esc is the interrupt every other coding-agent CLI uses. It escalates
        // cancel → force-cancel like Ctrl+C does, but stops there: quitting on
        // a keypress the user reached for to *stay* would be a trap. This arm
        // is reachable only on the MAIN surface; the side thread consumed Esc
        // above, so a side-thread Esc can never cancel the main run.
        KeyCode::Esc if state.is_busy() => return request_cancel(state, true),
        KeyCode::Esc => {
            state.notification = None;
        }
        _ => {}
    }
    Vec::new()
}

/// Scroll the conversation viewport by `delta` lines (negative = up).
/// Move focus across user turns. `delta` is -1 (older) or +1 (newer).
/// Does not modify `state.composer` — draft is always preserved (UI-N3/N4).
fn navigate_user_turn(state: &mut AppState, delta: i32) {
    let turns = crate::render::user_turn_summaries(state);
    if turns.is_empty() {
        state.notification = Some(Notification {
            level: NotificationLevel::Info,
            message: state.t().turn_nav_empty.to_string(),
        });
        return;
    }
    let last = turns.len() - 1;
    let next = match state.turn_nav {
        None if delta < 0 => Some(last),
        None => None, // already live; Shift+Down is a no-op
        Some(i) => {
            let n = i as i32 + delta;
            if n < 0 {
                Some(0)
            } else if n as usize > last {
                None // past the newest → live edge
            } else {
                Some(n as usize)
            }
        }
    };
    state.turn_nav = next;
    if let Some(i) = next {
        let (_, preview) = &turns[i.min(last)];
        let msg = state
            .t()
            .turn_nav
            .replacen("{}", &(i + 1).to_string(), 1)
            .replacen("{}", &turns.len().to_string(), 1);
        state.notification = Some(Notification {
            level: NotificationLevel::Info,
            message: format!("{msg} · {}", crate::render::truncate_display(preview, 48)),
        });
    } else {
        state.notification = Some(Notification {
            level: NotificationLevel::Info,
            message: state.t().turn_nav_live.to_string(),
        });
    }
}

/// The 待发送 item out under `command_id`, if one is.
fn pending_input_index(state: &AppState, command_id: &CommandId) -> Option<usize> {
    state
        .pending_inputs
        .iter()
        .position(|item| item.command_id() == Some(command_id))
}

fn pending_input_for<'a>(
    state: &'a mut AppState,
    command_id: &CommandId,
) -> Option<&'a mut crate::pending_inputs::PendingInput> {
    let index = pending_input_index(state, command_id)?;
    state.pending_inputs.get_mut(index)
}

/// An item left the list: keep selection in range, drop a stale hover.
fn forget_pending_input_row(state: &mut AppState) {
    state.pending_hover = None;
    state.pending_selected = state
        .pending_selected
        .min(state.pending_inputs.len().saturating_sub(1));
    if state.pending_inputs.is_empty() && state.workbench_focus == WorkbenchFocus::Pending {
        state.workbench_focus = WorkbenchFocus::Input;
    }
}

/// Whether the plan indicator currently occupies the state strip. Keyboard
/// focus follows the same rule the renderer shows, so a focus stop can never
/// point at a row that is not on screen.
fn plan_indicator_visible(state: &AppState) -> bool {
    crate::workbench::open_plan(state).is_some()
}

/// Move the workbench focus to the activity strip, or back to the composer
/// when there is no activity to select.
fn ensure_activity_focus(state: &mut AppState) -> WorkbenchFocus {
    if crate::activity::has_status_activities(state) {
        crate::activity::ensure_selection(state);
        WorkbenchFocus::Activity
    } else if crate::activity::running_background_count(state) > 0 {
        // No child rows, but the strip's background cell is painted: that
        // cell is the reachable focus (Enter opens the jobs list there).
        WorkbenchFocus::Background
    } else {
        WorkbenchFocus::Input
    }
}

/// Keep the Command focus on a command that still exists: the current pick if
/// it is still a candidate, otherwise the first one.
fn ensure_command_selection(state: &mut AppState) {
    let candidates = state.stoppable_commands();
    if candidates.is_empty() {
        state.command_selected = None;
        return;
    }
    if state
        .command_selected
        .as_ref()
        .is_none_or(|target| !candidates.iter().any(|c| &c.target == target))
    {
        state.command_selected = Some(candidates[0].target.clone());
    }
    reveal_selected_command(state);
}

/// Move the Command focus by one command, clamped to the candidate list.
fn select_command_delta(state: &mut AppState, delta: isize) {
    let candidates = state.stoppable_commands();
    if candidates.is_empty() {
        state.command_selected = None;
        return;
    }
    let current = state
        .command_selected
        .as_ref()
        .and_then(|target| candidates.iter().position(|c| &c.target == target))
        .unwrap_or(0);
    let next = if delta < 0 {
        current.saturating_sub(delta.unsigned_abs())
    } else {
        (current + delta as usize).min(candidates.len() - 1)
    };
    state.command_selected = Some(candidates[next].target.clone());
    reveal_selected_command(state);
}

/// Keep the selected command visible before any keyboard action can stop it.
fn reveal_selected_command(state: &mut AppState) {
    let Some(target) = state.command_selected.clone() else {
        return;
    };
    let Some((item, call)) = state.command_location(&target) else {
        return;
    };
    let width = crate::conversation::geometry::content_width(state);
    let line = match call {
        Some(call) => {
            crate::conversation::build::reveal_command_receipt(state, item, call);
            let (_, _, commands, _, _, _, _) = state.conversation_build(width);
            commands
                .iter()
                .find(|hit| hit.item == item && hit.call == call && !hit.receipt)
                .map(|hit| hit.line)
        }
        // A user shell is its own transcript item: its first row is the row.
        None => state.item_start_line(item, width),
    };
    if let Some(line) = line {
        let height = crate::conversation::geometry::viewport_height(state);
        let top = crate::conversation::geometry::effective_scroll(
            state.conv.scroll,
            state.conv.auto_scroll,
            state.conversation_lines(width).len(),
            height,
        );
        if line < top || line >= top + height {
            state.conv.scroll = line.saturating_sub(height / 2);
            state.conv.auto_scroll = false;
        }
    }
}

/// Toggle the focused command's output. Clicking its row does the same.
fn toggle_selected_command(state: &mut AppState) -> Vec<Effect> {
    let Some(target) = state.command_selected.clone() else {
        return Vec::new();
    };
    let Some((item, call)) = state.command_location(&target) else {
        state.command_selected = None;
        return Vec::new();
    };
    match call {
        Some(call) => {
            interaction::toggle_call(state, item, call);
        }
        None => {
            if let Some(effects) = open_output_view(state, item) {
                return effects;
            }
            // Enter on a local command hands its output window the keys, the
            // same gesture as clicking its row.
            if matches!(
                state.transcript.items().get(item),
                Some(crate::transcript::TranscriptItem::UserShell(_))
            ) {
                shell_output::focus_item(state, item);
                return Vec::new();
            }
            interaction::toggle_fold(state, item);
        }
    }
    state.conv.plain.clear();
    state.conv.plain_layout.clear();
    Vec::new()
}

/// Ask the runtime to stop ONE focused running execution. The row says
/// "stopping" from here on; only the runtime's terminal event says it stopped.
///
/// The selection is re-resolved against the current candidate set first, so a
/// stale pick — a command that finished, or a turn that ended — stops nothing.
fn stop_selected_command(state: &mut AppState) -> Vec<Effect> {
    let Some(selected) = state.command_selected.clone() else {
        return Vec::new();
    };
    let Some(candidate) = state
        .stoppable_commands()
        .into_iter()
        .find(|c| c.target == selected)
    else {
        state.command_selected = None;
        return Vec::new();
    };
    match candidate.target {
        crate::state::CommandTarget::Call(id) => {
            if !state
                .transcript
                .set_tool_stop(&id, crate::transcript::StopRequest::Sent)
            {
                state.command_selected = None;
                return Vec::new();
            }
            // The stopped command leaves the candidate set; keep the focus on
            // the next one rather than dropping the user back to the composer
            // mid-batch.
            ensure_command_selection(state);
            if state.command_selected.is_none() && state.workbench_focus == WorkbenchFocus::Command
            {
                state.workbench_focus = WorkbenchFocus::Input;
            }
            vec![Effect::Send(ClientCommand::CancelToolCall {
                session_id: state.session_id.clone(),
                call_id: id,
            })]
        }
        crate::state::CommandTarget::UserShell(id) => {
            // The row stays selected until its terminal event; the runtime's
            // second refusal is already a no-op, so no local "sent" flag is
            // invented here.
            vec![Effect::Send(ClientCommand::CancelUserShell {
                session_id: state.session_id.clone(),
                execution_id: id,
            })]
        }
    }
}

/// Ctrl+O opens or closes the latest tool receipt and its member details.
/// Reasoning is never projected into conversation history by this action.
///
/// An edit node's own drawer is its diff, so the same key folds the diff when
/// the latest execution IS an edit; otherwise it opens the process receipt.
fn toggle_current_expand(state: &mut AppState) {
    if let Some(index) = crate::conversation::build::keyboard_expand_target(state) {
        let reading = crate::conversation::interaction::reading_anchor(state);
        if let Some(expanded) = crate::conversation::build::toggle_edit_fold(state, index) {
            state.tools_expanded = expanded;
            crate::conversation::interaction::restore_reading_anchor(state, reading);
        } else if let Some(expanded) = crate::conversation::interaction::toggle_fold(state, index) {
            state.tools_expanded = expanded;
            for (item, call) in crate::conversation::build::keyboard_detail_calls(state, index) {
                state.transcript.set_call_expanded(item, call, expanded);
            }
        }
    }
    state.conv.fold_version = state.conv.fold_version.wrapping_add(1);
    state.conv.plain.clear();
    state.conv.plain_layout.clear();
    state.conv.plain_width = 0;
}

/// Jump conversation viewport to bottom (auto-follow resumes).
fn request_jump_to_bottom(state: &mut AppState) {
    interaction::jump_to_live_edge(state);
    state.jump_to_bottom = true;
    state.notification = Some(Notification {
        level: NotificationLevel::Info,
        message: state.t().back_to_bottom.to_string(),
    });
}

/// Jump conversation viewport to where the current/last Final answer begins.
///
/// A long answer scrolls its own opening off the top: the bottom of the answer
/// is what follows the live edge, so the reader reaches the start only by
/// paging back, and the completion line below says the turn ended without
/// saying where the answer started. The anchor comes from the SAME memoized
/// projection that paints, so the jump can never land on different lines than
/// the ones on screen. Pins auto-follow (a deliberate navigation is a scroll
/// away from the live edge, exactly like PageUp).
fn request_jump_to_final(state: &mut AppState) {
    let width = crate::conversation::geometry::content_width(state);
    let Some(anchor) = state.final_answer_anchor(width) else {
        state.notification = Some(Notification {
            level: NotificationLevel::Info,
            message: state.t().final_nav_empty.to_string(),
        });
        return;
    };
    let height = crate::conversation::geometry::viewport_height(state);
    let total = crate::conversation::build::conversation_line_count(state, width);
    let max_scroll = crate::conversation::geometry::max_scroll(total, height);
    state.active_screen = Screen::Conversation;
    state.workbench_focus = WorkbenchFocus::Conversation;
    state.turn_nav = None;
    state.conv.auto_scroll = false;
    // One row of breathing space above the answer, clamped so a Final near the
    // end of a short transcript cannot scroll past the content.
    state.conv.scroll = anchor.saturating_sub(1).min(max_scroll);
    state.notification = Some(Notification {
        level: NotificationLevel::Info,
        message: state.t().final_nav.to_string(),
    });
}

fn is_ctrl_c(key: &KeyEvent) -> bool {
    matches!(key.code, KeyCode::Char('\u{3}'))
        || (key.modifiers.contains(KeyModifiers::CONTROL)
            && matches!(key.code, KeyCode::Char('c' | 'C')))
}

fn should_disarm_ctrlc(key: &KeyEvent) -> bool {
    match key.code {
        KeyCode::Null => false,
        KeyCode::Char(c) if c.is_control() => false,
        _ => true,
    }
}

/// Read Unicode text from the local clipboard for the Windows-only Alt+V
/// paste path. `None` means the clipboard has no readable text (for example,
/// it holds an image); the caller then consumes the key without inserting.
fn read_clipboard_text() -> Option<String> {
    let mut clipboard = arboard::Clipboard::new().ok()?;
    clipboard.get_text().ok()
}

fn clear_quit_confirm_notification(state: &mut AppState) {
    state.clear_quit_confirm_notice();
}

/// Cancel the running turn; a repeat press only restates that the runtime is
/// already stopping it.
///
/// `interrupt` is the product distinction between the two stop gestures:
/// Esc stops the current execution but keeps input the person already sent
/// (`InterruptCurrentTurn`), while Ctrl+C is an abort and settles that input
/// cancelled (`CancelCurrentTurn`). Neither promises a stronger "force" stop:
/// the first command is durable and idempotent, so a repeat press must not
/// invent one. Ctrl+C alone escalates into quitting the client; Esc never
/// quits.
fn request_cancel(state: &mut AppState, interrupt: bool) -> Vec<Effect> {
    if state.cancel_repeat_armed {
        // Already asked once; nothing stronger exists to send.
        return Vec::new();
    }
    if state.cancel_armed {
        state.cancel_repeat_armed = true;
        state.notification = Some(Notification {
            level: NotificationLevel::Warning,
            message: "仍在停止当前任务…按 Ctrl+C 可退出客户端".to_string(),
        });
        return Vec::new();
    }
    state.cancel_armed = true;
    state.turn_cancel_requested = true;
    state.notification = Some(Notification {
        level: NotificationLevel::Warning,
        message: "正在停止当前任务…".to_string(),
    });
    let command = if interrupt {
        ClientCommand::InterruptCurrentTurn {
            session_id: state.session_id.clone(),
            start_next: true,
        }
    } else {
        ClientCommand::CancelCurrentTurn {
            session_id: state.session_id.clone(),
        }
    };
    vec![Effect::Send(command)]
}

/// Move keyboard focus to the `/btw` side thread.
///
/// The main draft is stashed in the side thread's slot and the side thread's
/// own draft becomes the live composer, so one composer implementation serves
/// both surfaces without leaking text across them.
pub(super) fn enter_btw(state: &mut AppState) {
    if state.surface == crate::btw::SurfaceFocus::Btw {
        return;
    }
    std::mem::swap(&mut state.composer, &mut state.btw.draft);
    state.surface = SurfaceFocus::Btw;
    state.workbench_focus = WorkbenchFocus::Input;
    state.notification = None;
    // A main cancel armed before the user came here must not stay armed across
    // a surface where Ctrl+C means something else.
    state.disarm_ctrlc();
    crate::suggestion::dismiss(state);
}

/// Return to the main surface. Navigation only — never a cancellation.
pub(super) fn leave_btw(state: &mut AppState) {
    if state.surface != SurfaceFocus::Btw {
        return;
    }
    std::mem::swap(&mut state.composer, &mut state.btw.draft);
    state.surface = SurfaceFocus::Main;
    state.workbench_focus = WorkbenchFocus::Input;
}

/// Send the side thread's draft as its next question.
fn submit_btw(state: &mut AppState) -> Vec<Effect> {
    if state.btw.generating {
        state.notification = Some(Notification {
            level: NotificationLevel::Warning,
            message: state.t().btw_busy.to_string(),
        });
        return Vec::new();
    }
    let text = state.composer.take();
    let trimmed = text.trim();
    let question = trimmed
        .strip_prefix("/btw")
        .map(str::trim)
        .unwrap_or(trimmed);
    if question.is_empty() {
        return Vec::new();
    }
    state.btw.scroll = 0;
    vec![Effect::Send(ClientCommand::Btw {
        session_id: state.session_id.clone(),
        question: question.to_string(),
    })]
}

/// `Ctrl+C` on the side thread: stop only its own answer.
///
/// With nothing streaming it clears a draft instead. A side surface never
/// quits the app and never cancels the main run.
fn cancel_btw_answer(state: &mut AppState) -> Vec<Effect> {
    if !state.btw.generating {
        if !state.composer.is_empty() {
            state.composer.replace("");
        }
        state.notification = None;
        return Vec::new();
    }
    vec![Effect::Send(ClientCommand::CancelBtw {
        session_id: state.session_id.clone(),
    })]
}

/// Hand the current draft to `$EDITOR` (Ctrl+X Ctrl+E).
pub(super) fn open_external_editor(state: &mut AppState) -> Vec<Effect> {
    // The seed is the REAL buffer. A ghost suggestion is not a draft and must
    // not travel into `$EDITOR`, so it is dropped rather than hidden.
    crate::suggestion::dismiss(state);
    vec![Effect::OpenExternalEditor {
        text: state.composer.canonical_text(),
    }]
}

/// Entering history browse spends the ghost. Hiding it would not be enough:
/// stepping back past the newest entry restores an empty draft, and a
/// suggestion the user has already scrolled away from must not reappear.
fn dismiss_suggestion_on_history_browse(state: &mut AppState) {
    if state.composer.is_browsing_history() {
        crate::suggestion::dismiss(state);
    }
}

/// Cycle the permission profile (Shift+Tab), least → most privileged.
///
/// The chip stays on the last runtime-acked value until `SessionUpdated`.
/// `pending_permission` only lets a second Shift+Tab before that ack
/// compute the next step instead of re-sending the same one.
fn cycle_permission_profile(state: &mut AppState) -> Vec<Effect> {
    let from = state.pending_permission.unwrap_or(state.mode);
    let next = match from {
        PermissionProfile::RequestApproval => PermissionProfile::Assisted,
        PermissionProfile::Assisted => PermissionProfile::FullAccess,
        PermissionProfile::FullAccess => PermissionProfile::RequestApproval,
    };
    state.pending_permission = Some(next);
    vec![Effect::Send(ClientCommand::SetPermissionProfile {
        session_id: state.session_id.clone(),
        mode: next,
        contract: None,
    })]
}

fn handle_ctrl_c(state: &mut AppState) -> Vec<Effect> {
    // Ctrl+C owns cancellation/clear/quit; a visible candidate menu must not
    // survive the key that clears the draft under it.
    state.completion.reset_on_edit();
    // A foreground local command is this client's own work. Stop exactly that
    // execution; never the agent, the side thread, or the application. A
    // second press while it is still stopping re-sends the same id and must
    // not fall through to the quit prompt.
    if !state.is_busy()
        && let Some(shell) = state.running_user_shell()
    {
        let execution_id = shell.id.clone();
        state.notification = Some(Notification {
            level: NotificationLevel::Info,
            message: state.t().user_shell_cancel_requested.to_string(),
        });
        return vec![Effect::Send(ClientCommand::CancelUserShell {
            session_id: state.session_id.clone(),
            execution_id,
        })];
    }
    // An empty Shell composer: Ctrl+C leaves the mode before it can arm quit.
    if state.input_mode == crate::shell_mode::InputMode::Shell && state.composer.is_empty() {
        shell::exit(state);
        state.disarm_ctrlc();
        state.notification = None;
        return Vec::new();
    }
    if state.is_busy() {
        // Third press: the runtime is still stopping the turn, so exit the
        // client rather than trap the user in cancel-only key handling.
        if state.cancel_repeat_armed {
            state.notification = None;
            return request_exit(state);
        }
        request_cancel(state, false)
    } else {
        // A draft on screen makes Ctrl+C "clear what I typed", not "leave" —
        // arming a quit here turns a routine erase into a two-key exit.
        if !state.composer.is_empty() {
            state.composer.replace("");
            touch_slash_filter(state);
            state.notification = None;
            return Vec::new();
        }
        if state.quit_armed {
            state.notification = None;
            return request_exit(state);
        }
        state.quit_armed = true;
        state.quit_confirm_notice = true;
        state.notification = Some(Notification {
            level: NotificationLevel::Info,
            message: QUIT_CONFIRM_MESSAGE.to_string(),
        });
        Vec::new()
    }
}

/// Begin an explicit exit through the one decision path.
///
/// Nothing is stopped, left running, or closed here: a fresh runtime snapshot
/// decides whether there IS affected work, and only the user's confirmed
/// choice acts on it. Repeated exit keys while that read is in flight are
/// ignored, so a rapid burst cannot open duplicate dialogs.
fn request_exit(state: &mut AppState) -> Vec<Effect> {
    if state.quit_pending || state.terminal_lost || state.exit.inspecting || state.overlay.is_some()
    {
        return Vec::new();
    }
    state.exit.generation = state.exit.generation.wrapping_add(1);
    state.exit.inspecting = true;
    state.disarm_ctrlc();
    state.notification = None;
    vec![Effect::InspectExit {
        generation: state.exit.generation,
    }]
}

/// Open the exit confirmation from one authoritative impact.
///
/// The safe choice is the default. "Continue" is a real option only when every
/// affected execution can survive this client; a batch option must never
/// silently end part of what it claims to continue.
fn open_exit_dialog(state: &mut AppState, impact: ExitImpact) -> Vec<Effect> {
    let t = state.t();
    let total = impact.tasks.len();
    // A short terminal cannot pay for the supporting descriptions: the
    // workbench caps the overlay at the available height, and keeping the
    // title, the affected rows and the safe choice together is what makes the
    // decision operable. Width is handled at render time so a live resize
    // recomputes it; labels and any disabled reason are never dropped.
    let compact = state.size.1 < 30;
    let background = match impact.continue_block() {
        None => SelectionOption::new(EXIT_OPTION_BACKGROUND, t.exit_background)
            .description(t.exit_background_desc),
        Some(block) => SelectionOption::new(EXIT_OPTION_BACKGROUND, t.exit_background)
            .description(t.exit_background_desc)
            .disabled(match block {
                ExitContinueBlock::RuntimeEndsWithClient => t.exit_block_embedded,
                ExitContinueBlock::TurnAlreadyStopping => t.exit_block_turn_stopping,
            }),
    };
    let options = vec![
        SelectionOption::new(EXIT_OPTION_STOP, t.exit_stop).description(t.exit_stop_desc),
        background,
        SelectionOption::new(EXIT_OPTION_STAY, t.exit_stay).description(t.exit_stay_desc),
    ];
    let summary = if total == 1 {
        t.exit_summary_one.to_string()
    } else {
        t.exit_summary_many.replace("{}", &total.to_string())
    };
    let model = SelectionModel::new(t.exit_title, options, false)
        .with_description(summary)
        // A destructive confirmation is deliberate: a stray digit must not
        // stop tasks.
        .without_quick_select()
        .focus_key(EXIT_OPTION_STAY);
    state.overlay = Some(Overlay::ConfirmExit(Box::new(ExitConfirmOverlay {
        model,
        impact,
        compact,
    })));
    Vec::new()
}

/// The queries an open read-only page still owes, in one place.
///
/// Both callers (a runtime fact that dirtied the page, and the live cadence on
/// an idle tick) go through this so the trace and usage pages can never grow two
/// refresh paths with different correlation or window arithmetic.
fn page_tail_queries(state: &mut AppState) -> Vec<Effect> {
    let mut effects = Vec::new();
    if state.active_screen == Screen::Trace && state.trace.track.wants_refresh() {
        let session_id = state
            .trace
            .loaded
            .as_ref()
            .map(|l| l.session.session_id.clone())
            .unwrap_or_else(|| state.session_id.clone());
        effects.push(Effect::Send(crate::observability::issue_query(
            &mut state.trace,
            session_id,
            None,
            0,
            80,
        )));
    }
    // The Context section's snapshot is also PUSHED by the runtime
    // (`ContextUsage`), so it needs no query here. The Usage section is a ledger
    // aggregate, and only a query refreshes it — for as long as the page is up,
    // whichever section the reader is in, because both sections are on screen.
    if state.active_screen == Screen::Context && state.usage.track.wants_refresh() {
        effects.push(Effect::Send(crate::usage::query(state)));
    }
    // The schedule page's rows change asynchronously (a dispatcher claims a
    // slot), so the page re-reads the runtime on a bounded cadence rather than
    // holding a projection the client cannot refresh.
    effects.extend(crate::schedules::tail_queries(
        state,
        std::time::Instant::now(),
    ));
    effects.extend(crate::bots::tail_queries(state, std::time::Instant::now()));
    effects.extend(crate::bot_work::tail_queries(
        state,
        std::time::Instant::now(),
    ));
    effects.extend(crate::bot_automation::tail_queries(
        state,
        std::time::Instant::now(),
    ));
    // The memory page's capture/Dream counters move while the page is open,
    // and its preview follows the selection. Both are read-only queries.
    effects.extend(crate::memory::tail_queries(
        state,
        std::time::Instant::now(),
    ));
    effects
}

#[cfg(test)]
mod child_identity_tests;
#[cfg(test)]
mod command_row_tests;
#[cfg(test)]
mod context_refresh_tests;
#[cfg(test)]
mod foreign_session_tests;
#[cfg(test)]
mod history_replay_tests;
#[cfg(test)]
mod input_recovery_tests;

#[cfg(test)]
mod goal_terminal_tests;

#[cfg(test)]
mod find_tests;

#[cfg(test)]
mod output_view_tests;

#[cfg(test)]
mod pending_input_tests;

#[cfg(test)]
mod plan_confirm_tests;

#[cfg(test)]
mod disclosure_tests {
    use super::*;
    use crate::state::Boot;
    use crate::transcript::TranscriptItem;
    use crossterm::event::{MouseButton, MouseEvent};
    use leveler_client_protocol::{SessionId, ToolCallId};

    fn test_state() -> AppState {
        let mut s = AppState::new(
            crate::theme::Theme::no_color(),
            Boot {
                session_id: SessionId::new("s1"),
                user: "u".into(),
                version: "0.1.0".into(),
                show_welcome: false,
                draft_path: None,
                history_path: None,
                context_window: 200_000,
                locale: crate::i18n::Locale::Zh,
                untrusted_config: Vec::new(),
                model_notice: None,
                thinking: None,
            },
        );
        s.size = (80, 40);
        s.conv.rect = Some((0, 2, 80, 30));
        s.conv.auto_scroll = false;
        s.conv.scroll = 0;
        s
    }

    fn finished_tool(s: &mut AppState, id: &str, name: &str, args: &str) {
        s.transcript.push_tool_started(
            ToolCallId::new(id),
            name.into(),
            args.into(),
            false,
            0,
            None,
            None,
        );
        s.transcript
            .complete_tool(&ToolCallId::new(id), true, "done".into(), 1200, None);
    }

    /// Three finished work-tool groups separated by user rows — the layout the
    /// per-group disclosure contract is about.
    fn three_groups(s: &mut AppState) {
        s.transcript.push_user("q1".into());
        // Group disclosure is the subject here; a command call's row owns its
        // own per-call disclosure instead (see `command_row_tests`).
        finished_tool(s, "a1", "web_search", r#"{"query":"cargo test"}"#);
        s.transcript.push_user("q2".into());
        finished_tool(s, "b1", "read", r#"{"path":"a.rs"}"#);
        s.transcript.push_user("q3".into());
        finished_tool(s, "c1", "grep", r#"{"pattern":"x"}"#);
        s.transcript.push_user("tail".into());
    }

    /// Screen row of absolute content line `abs_line` under the current rect
    /// (padding comes from the same geometry policy as the renderer).
    fn screen_row_of(s: &AppState, abs_line: usize) -> u16 {
        let (_, ry, rw, rh) = s.conv.rect.unwrap();
        let total = s.conversation_lines_and_hits(rw as usize).0.len();
        let pad = crate::conversation::geometry::painted_top_padding(s, total, rh as usize);
        ry + (pad + abs_line) as u16
    }

    fn click(s: &mut AppState, col: u16, row: u16) {
        reduce(
            s,
            Action::Mouse(MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: col,
                row,
                modifiers: KeyModifiers::empty(),
            }),
        );
    }

    fn expanded_flags(s: &AppState) -> Vec<(usize, bool)> {
        s.transcript
            .items()
            .iter()
            .enumerate()
            .filter_map(|(i, item)| match item {
                TranscriptItem::ToolGroup(g) => Some((
                    i,
                    g.calls
                        .first()
                        .is_some_and(|c| s.conv.process_fold_expanded(&c.id)),
                )),
                _ => None,
            })
            .collect()
    }

    /// Reasoning is provider-returned semantic content: it renders as ONE
    /// mutable Thought block while it streams, and a boundary freezes it as
    /// immutable history. No delta appends a second item, and a second segment
    /// is its own Thought.
    #[test]
    fn reasoning_streams_one_mutable_thought_then_freezes_it() {
        let mut s = test_state();
        s.transcript.push_user("详细看下这是一个什么项目？".into());
        let items_before = s.transcript.items().len();
        reduce(&mut s, Action::Runtime(RuntimeEvent::ReasoningStarted));
        reduce(
            &mut s,
            Action::Runtime(RuntimeEvent::ReasoningDelta {
                delta: "先看 catalog。".into(),
            }),
        );
        reduce(
            &mut s,
            Action::Runtime(RuntimeEvent::ReasoningDelta {
                delta: "再补测试。".into(),
            }),
        );
        assert_eq!(
            s.transcript.items().len(),
            items_before + 1,
            "one Thought block for the whole stream, not one per delta"
        );
        assert!(s.transcript.is_thinking());
        let plain: String = s
            .conversation_lines_and_hits(80)
            .0
            .iter()
            .map(crate::selection::line_to_plain)
            .collect();
        assert!(
            plain.contains("先看 catalog。"),
            "live reasoning renders as it streams: {plain}"
        );
        assert!(
            plain.contains("再补测试。"),
            "one live block carries the whole stream, not one per delta: {plain}"
        );

        // The runtime reports the boundary: the Thought freezes with its own
        // measured duration and stops being the live block.
        reduce(
            &mut s,
            Action::Runtime(RuntimeEvent::ReasoningCompleted { elapsed_ms: 1600 }),
        );
        assert!(!s.transcript.is_thinking());
        // A later segment is a NEW Thought; the frozen one cannot be reopened.
        reduce(
            &mut s,
            Action::Runtime(RuntimeEvent::ReasoningDelta {
                delta: "第二轮。".into(),
            }),
        );
        let thoughts: Vec<&crate::transcript::ThoughtBlock> = s
            .transcript
            .items()
            .iter()
            .filter_map(|i| match i {
                TranscriptItem::Thought(b) => Some(b),
                _ => None,
            })
            .collect();
        assert_eq!(thoughts.len(), 2);
        assert!(thoughts[0].done && !thoughts[0].interrupted);
        assert_eq!(thoughts[0].duration_ms, Some(1600));
        assert!(!thoughts[1].done);
    }

    /// A segment that never receives the runtime's completion is frozen as
    /// interrupted, never presented as a finished Thought.
    #[test]
    fn interrupted_reasoning_is_marked_not_completed() {
        let mut s = test_state();
        reduce(&mut s, Action::Runtime(RuntimeEvent::ReasoningStarted));
        reduce(
            &mut s,
            Action::Runtime(RuntimeEvent::ReasoningDelta {
                delta: "半句话".into(),
            }),
        );
        reduce(
            &mut s,
            Action::Runtime(RuntimeEvent::ToolCallStarted {
                id: ToolCallId::new("t1"),
                name: "read".into(),
                arguments: r#"{"path":"a.rs"}"#.into(),
                parallel: false,
                model_step: None,
                answer_effect: None,
            }),
        );
        let thought = s
            .transcript
            .items()
            .iter()
            .find_map(|i| match i {
                TranscriptItem::Thought(b) => Some(b),
                _ => None,
            })
            .expect("the Thought stays on screen");
        assert!(
            thought.done && thought.interrupted,
            "a boundary without completion is an interrupted Thought"
        );
        // The elapsed it actually got is reported, never a fabricated zero.
        assert!(thought.duration_ms.is_some());
        assert!(!s.transcript.is_thinking());
    }

    /// Interim prose between tool calls is communication: however long, it
    /// is painted in full and owns no disclosure row, so no click can hide it.
    #[test]
    fn long_progress_prose_is_painted_in_full_and_owns_no_disclosure_row() {
        let mut s = test_state();
        let long = "关键判断：状态色没走 token\n\n方案：局部收敛\n\n其实更稳妥：先查同域页面\n\n先看白黑主题";
        s.transcript.push_user("优化一下".into());
        for (message, tool) in [("m1", "r1"), ("m2", "r2")] {
            let id = leveler_client_protocol::MessageId::new(message);
            s.transcript.begin_assistant(id.clone());
            s.transcript.append_assistant(&id, long);
            s.transcript.finish_assistant(&id);
            finished_tool(&mut s, tool, "read", r#"{"path":"a.rs"}"#);
        }
        let (lines, hits) = s.conversation_lines_and_hits(80);
        assert!(
            !hits.iter().any(|(_, item)| matches!(
                s.transcript.items().get(*item),
                Some(TranscriptItem::Assistant(_))
            )),
            "prose owns no disclosure row: {hits:?}"
        );
        let plain: Vec<String> = lines.iter().map(crate::selection::line_to_plain).collect();
        assert_eq!(
            plain.iter().filter(|l| l.contains("先看白黑主题")).count(),
            2,
            "both progress blocks are painted in full: {plain:?}"
        );
        assert!(!plain.iter().any(|l| l.contains("过程说明")), "{plain:?}");
    }

    /// A Final answer contributes no disclosure row, so no cell inside it can
    /// fold the answer away.
    #[test]
    fn a_final_answer_owns_no_disclosure_row() {
        let mut s = test_state();
        s.transcript.push_user("优化一下".into());
        let id = leveler_client_protocol::MessageId::new("m1");
        s.transcript.begin_assistant(id.clone());
        s.transcript.append_assistant(
            &id,
            "改完了。\n\n状态色已统一。\n\n搜索已修复。\n\npnpm lint 通过。",
        );
        s.transcript.finish_assistant(&id);
        s.transcript.push_turn_end(
            crate::transcript::TurnEndStatus::Completed,
            0,
            3,
            None,
            None,
        );
        let answer = s
            .transcript
            .items()
            .iter()
            .position(|item| matches!(item, TranscriptItem::Assistant(_)))
            .unwrap();
        let hits = s.conversation_lines_and_hits(80).1.as_ref().clone();
        assert!(
            !hits.iter().any(|(_, item)| *item == answer),
            "the answer must not be foldable: {hits:?}"
        );
    }

    #[test]
    fn user_shell_row_click_gives_its_output_window_the_keys() {
        let mut s = test_state();
        three_groups(&mut s);
        s.transcript.push_user_shell_started(
            leveler_core::UserShellId::new("ush-9"),
            "cargo test".into(),
            "/repo".into(),
            0,
        );
        s.transcript.complete_user_shell(
            &leveler_core::UserShellId::new("ush-9"),
            Some(0),
            4200,
            crate::transcript::UserShellStatus::Success,
        );
        let shell_idx = s
            .transcript
            .user_shell_index(&leveler_core::UserShellId::new("ush-9"))
            .unwrap();
        let hits = s.conversation_lines_and_hits(80).1.as_ref().clone();
        let (line, item) = *hits.iter().find(|(_, i)| *i == shell_idx).unwrap();
        let row = screen_row_of(&s, line);
        click(&mut s, 3, row);
        assert_eq!(
            s.active_screen,
            crate::screen::Screen::Conversation,
            "a user shell stays inline, never on a second surface"
        );
        assert_eq!(
            s.shell_output_focus.as_ref().map(ToString::to_string),
            Some("ush-9".to_string()),
            "the click focuses THAT execution's window"
        );
        assert!(
            expanded_flags(&s).iter().all(|(_, e)| !e),
            "no tool group was toggled by the shell click"
        );

        // Esc hands the keys back without touching the record.
        reduce(
            &mut s,
            Action::Key(KeyEvent::new(KeyCode::Esc, KeyModifiers::empty())),
        );
        assert!(s.shell_output_focus.is_none(), "Esc releases the window");
        let _ = item;
    }

    #[test]
    fn the_running_header_stop_zone_cancels_without_toggling() {
        let mut s = test_state();
        s.transcript.push_user_shell_started(
            leveler_core::UserShellId::new("ush-stop"),
            "sleep 30".into(),
            "/repo".into(),
            0,
        );
        let shell_idx = s
            .transcript
            .user_shell_index(&leveler_core::UserShellId::new("ush-stop"))
            .unwrap();
        let hits = s.conversation_lines_and_hits(80).1.as_ref().clone();
        let (line, _) = *hits.iter().find(|(_, i)| *i == shell_idx).unwrap();
        let row = screen_row_of(&s, line);
        let (x, _, w, _) = s.conv.rect.unwrap();
        let effects = reduce(
            &mut s,
            Action::Mouse(MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: x + w.saturating_sub(2),
                row,
                modifiers: KeyModifiers::empty(),
            }),
        );
        assert!(
            matches!(
                effects.as_slice(),
                [Effect::Send(leveler_client_protocol::ClientCommand::CancelUserShell { execution_id, .. })]
                    if execution_id.as_str() == "ush-stop"
            ),
            "{effects:?}"
        );
        let TranscriptItem::UserShell(shell) = &s.transcript.items()[shell_idx] else {
            panic!("shell expected");
        };
        assert!(
            shell.status == crate::transcript::UserShellStatus::Running,
            "stop does not touch the record"
        );
    }

    #[test]
    fn two_groups_stay_expanded_simultaneously() {
        let mut s = test_state();
        three_groups(&mut s);
        let hits = s.conversation_lines_and_hits(80).1.as_ref().clone();
        let (line_a, item_a) = hits[0];
        let row = screen_row_of(&s, line_a);
        click(&mut s, 1, row);
        // A stays open while C is opened — history is not a radio group.
        let hits = s.conversation_lines_and_hits(80).1.as_ref().clone();
        let (line_c, item_c) = *hits.iter().find(|(_, i)| *i > item_a + 1).unwrap();
        let row = screen_row_of(&s, line_c);
        click(&mut s, 1, row);
        let flags = expanded_flags(&s);
        let open: Vec<usize> = flags.iter().filter(|(_, e)| *e).map(|(i, _)| *i).collect();
        assert_eq!(open, vec![item_a, item_c], "both stay open: {flags:?}");
        // Collapse A independently; C must remain open.
        let hits = s.conversation_lines_and_hits(80).1.as_ref().clone();
        let (line_a2, _) = *hits.iter().find(|(_, i)| *i == item_a).unwrap();
        let row = screen_row_of(&s, line_a2);
        click(&mut s, 1, row);
        let flags = expanded_flags(&s);
        let open: Vec<usize> = flags.iter().filter(|(_, e)| *e).map(|(i, _)| *i).collect();
        assert_eq!(open, vec![item_c], "collapsing A leaves C open: {flags:?}");
    }

    #[test]
    fn scrolled_to_middle_click_lands_on_the_painted_row() {
        let mut s = test_state();
        for i in 0..30 {
            s.transcript.push_user(format!("early {i}"));
        }
        three_groups(&mut s);
        for i in 0..30 {
            s.transcript.push_user(format!("late {i}"));
        }
        // Pinned mid-history: the middle disclosure is inside the viewport.
        let (lines, hits) = s.conversation_lines_and_hits(80);
        let (line_b, item_b) = hits[1];
        let (_, ry, _, rh) = s.conv.rect.unwrap();
        let scroll = line_b.saturating_sub(rh as usize / 2);
        let max_scroll = lines.len().saturating_sub(rh as usize);
        let scroll = scroll.min(max_scroll);
        s.conv.auto_scroll = false;
        s.conv.scroll = scroll;
        let row = ry + (line_b - scroll) as u16;
        click(&mut s, 1, row);
        let flags = expanded_flags(&s);
        assert!(
            flags.iter().all(|(i, e)| *e == (*i == item_b)),
            "mid-scroll click toggles the painted group: {flags:?}"
        );
    }

    #[test]
    fn hit_identity_survives_invisible_items_between_groups() {
        let mut s = test_state();
        s.transcript.push_user("q".into());
        // A silent successful probe group renders NOTHING — its transcript
        // item still occupies an index the hit map must step over.
        s.transcript.push_tool_started(
            ToolCallId::new("s1"),
            "run_command".into(),
            r#"{"program":"ls"}"#.into(),
            false,
            0,
            None,
            None,
        );
        s.transcript
            .complete_tool(&ToolCallId::new("s1"), true, "".into(), 3, None);
        s.transcript.push_user("between".into());
        finished_tool(&mut s, "w1", "grep", r#"{"pattern":"x"}"#);
        // Close the trailing group: an open group is live work, not history.
        s.transcript.push_user("tail".into());
        let hits = s.conversation_lines_and_hits(80).1.as_ref().clone();
        assert_eq!(hits.len(), 1, "only the visible work group: {hits:?}");
        let (line, item) = hits[0];
        let row = screen_row_of(&s, line);
        click(&mut s, 1, row);
        let flags = expanded_flags(&s);
        assert!(
            flags.iter().any(|(i, e)| *i == item && *e),
            "the click toggles the grep group, not the silent one: {flags:?}"
        );
    }

    #[test]
    fn hundred_group_history_random_clicks_land() {
        let mut s = test_state();
        s.conv.rect = Some((0, 2, 100, 24));
        for i in 0..100 {
            s.transcript.push_user(format!("turn {i}"));
            finished_tool(
                &mut s,
                &format!("g{i}"),
                if i % 3 == 0 { "grep" } else { "read" },
                &format!(r#"{{"path":"f{i}.rs"}}"#),
            );
        }
        s.transcript.push_user("tail".into());
        let (lines, hits) = s.conversation_lines_and_hits(100);
        assert_eq!(hits.len(), 100);
        let (_, ry, _, rh) = s.conv.rect.unwrap();
        let max_scroll = lines.len().saturating_sub(rh as usize);
        // Deterministic spread of historical picks: near start, middle, end.
        for pick in [3usize, 49, 71, 96] {
            let (line, item) = s.conversation_lines_and_hits(100).1[pick];
            let scroll = line.saturating_sub(rh as usize / 2).min(max_scroll);
            s.conv.auto_scroll = false;
            s.conv.scroll = scroll;
            let row = ry + (line - scroll) as u16;
            click(&mut s, 1, row);
            let flags = expanded_flags(&s);
            assert!(
                flags.iter().all(|(i, e)| *e == (*i == item)),
                "pick {pick}: exactly one group open"
            );
            // Fold back so the next pick starts from a collapsed history.
            let hits = s.conversation_lines_and_hits(100).1.as_ref().clone();
            let (line2, _) = *hits.iter().find(|(_, i)| *i == item).unwrap();
            let scroll2 = line2.saturating_sub(rh as usize / 2);
            let total = s.conversation_lines_and_hits(100).0.len();
            let scroll2 = scroll2.min(total.saturating_sub(rh as usize));
            s.conv.scroll = scroll2;
            let row2 = ry + (line2 - scroll2) as u16;
            click(&mut s, 1, row2);
        }
        assert!(
            expanded_flags(&s).iter().all(|(_, e)| !e),
            "history fully folded again"
        );
    }

    #[test]
    fn live_edge_click_lands_while_auto_following() {
        let mut s = test_state();
        // Dynamic chrome: the painted viewport (height 22) is NOT what a
        // rows-minus-constant guess would give for size (80, 40) — busy
        // status, an active plan, and a tall composer all shrink it.
        s.conv.rect = Some((0, 5, 80, 22));
        for i in 0..40 {
            s.transcript.push_user(format!("filler row {i}"));
        }
        three_groups(&mut s);
        // Live edge: the renderer has been auto-following; the pinned scroll
        // value in state is stale (never synced since the user last scrolled).
        s.conv.auto_scroll = true;
        s.conv.scroll = 0;

        let (lines, hits) = s.conversation_lines_and_hits(80);
        let total = lines.len();
        let (_, ry, _, rh) = s.conv.rect.unwrap();
        let live_scroll = total.saturating_sub(rh as usize);
        let (line_c, item_c) = *hits.last().unwrap();
        assert!(
            line_c >= live_scroll,
            "fixture: the last disclosure must be on the live screen"
        );
        let row = ry + (line_c - live_scroll) as u16;
        click(&mut s, 1, row);

        for (i, expanded) in expanded_flags(&s) {
            assert_eq!(
                expanded,
                i == item_c,
                "the click must land on the group painted under the cursor"
            );
        }
        assert!(s.conv.selection.anchor.is_none(), "no selection began");
        // The viewport was frozen exactly where the live edge was painted —
        // leaving auto-follow must not make the screen jump.
        assert!(!s.conv.auto_scroll);
        assert_eq!(
            s.conv.scroll, live_scroll,
            "pin must capture the painted scroll, not a stale or guessed one"
        );
    }

    /// DF-TUI-REASONING-7: a user who scrolled up is not dragged back to the
    /// bottom by a reasoning stream. Auto-follow stays off, the pinned scroll
    /// does not move, and the growth is counted as unread instead of painted.
    #[test]
    fn a_reasoning_delta_does_not_pull_a_scrolled_up_viewport() {
        let mut s = test_state();
        s.conv.rect = Some((0, 5, 80, 22));
        for i in 0..60 {
            s.transcript.push_user(format!("history row {i}"));
        }
        s.conv.auto_scroll = false;
        s.conv.scroll = 5;
        s.conv.last_len = crate::conversation::build::conversation_line_count(&s, 80);

        reduce(&mut s, Action::Runtime(RuntimeEvent::ReasoningStarted));
        for i in 0..40 {
            reduce(
                &mut s,
                Action::Runtime(RuntimeEvent::ReasoningDelta {
                    delta: format!("推理片段 {i} 很长很长很长很长\n"),
                }),
            );
        }
        crate::conversation::sync_scroll(&mut s);

        assert!(
            !s.conv.auto_scroll,
            "a live reasoning update must not resume auto-follow"
        );
        assert_eq!(s.conv.scroll, 5, "the pinned viewport must not move");
        assert_eq!(
            s.conv.unread, 1,
            "a live reasoning row is unread while the reader is scrolled up"
        );
    }

    /// DF-TUI-REASONING-11: a runtime-authored notice rides the user transport
    /// role but is not user input, and it is not model reasoning. It must wear
    /// neither the user author bar nor a Thought header.
    #[test]
    fn a_runtime_notice_message_is_not_styled_as_user_or_thought() {
        use leveler_client_protocol::{MessageId, UiMessage, UiMessageKind, UiRole};
        let mut s = test_state();
        reduce(
            &mut s,
            Action::Runtime(RuntimeEvent::UserMessageAdded {
                message: UiMessage {
                    id: MessageId::new("m1"),
                    role: UiRole::User,
                    text: "Goal remains active. I wrote this myself.".into(),
                    ordinal: None,
                    kind: Some(UiMessageKind::RuntimeNotice),
                    images: 0,
                    image_refs: Vec::new(),
                },
            }),
        );
        assert!(
            !s.transcript
                .items()
                .iter()
                .any(|i| matches!(i, TranscriptItem::User(_))),
            "a runtime notice must not be a user message: {:?}",
            s.transcript.items()
        );
        assert!(
            !s.transcript
                .items()
                .iter()
                .any(|i| matches!(i, TranscriptItem::Thought(_))),
            "a runtime notice must not be a Thought: {:?}",
            s.transcript.items()
        );
        assert!(
            s.transcript
                .items()
                .iter()
                .any(|i| matches!(i, TranscriptItem::Note(_))),
            "it is a runtime notice: {:?}",
            s.transcript.items()
        );
    }

    #[test]
    fn top_aligned_short_transcript_clicks_land_on_each_group() {
        let mut s = test_state();
        three_groups(&mut s);
        // Short transcript starts at the viewport top.
        let hits = s.conversation_lines_and_hits(80).1.as_ref().clone();
        assert_eq!(hits.len(), 3);
        for (line, item) in hits {
            let row = screen_row_of(&s, line);
            click(&mut s, 40, row); // any column on the row is a target
            let flags = expanded_flags(&s);
            assert!(
                flags.iter().all(|(i, e)| *e == (*i == item)),
                "row {line} must toggle item {item} only: {flags:?}"
            );
            let row = screen_row_of(&s, line);
            click(&mut s, 40, row); // fold back before the next round
        }
    }

    #[test]
    fn click_toggles_exactly_the_target_group_and_back() {
        let mut s = test_state();
        three_groups(&mut s);
        let hits = s.conversation_lines_and_hits(80).1;
        assert_eq!(hits.len(), 3, "three disclosure rows: {hits:?}");

        // Expand the MIDDLE (historical) group — not the latest.
        let (line_b, item_b) = hits[1];
        let row = screen_row_of(&s, line_b);
        click(&mut s, 1, row);
        for (i, expanded) in expanded_flags(&s) {
            assert_eq!(expanded, i == item_b, "only the clicked group opens");
        }
        assert!(
            s.conv.selection.anchor.is_none() && !s.conv.selection.dragging,
            "a disclosure click never begins a selection"
        );

        // Click the same header again (rows may have shifted) — collapses it.
        let hits = s.conversation_lines_and_hits(80).1;
        let (line_b2, _) = *hits.iter().find(|(_, i)| *i == item_b).unwrap();
        let row = screen_row_of(&s, line_b2);
        click(&mut s, 1, row);
        assert!(
            expanded_flags(&s).iter().all(|(_, e)| !e),
            "second click collapses the group again"
        );
    }

    #[test]
    fn oldest_group_is_independently_expandable() {
        let mut s = test_state();
        three_groups(&mut s);
        let hits = s.conversation_lines_and_hits(80).1;
        let (line_a, item_a) = hits[0];
        let row = screen_row_of(&s, line_a);
        click(&mut s, 1, row);
        for (i, expanded) in expanded_flags(&s) {
            assert_eq!(expanded, i == item_a, "history is individually addressable");
        }
    }

    #[test]
    fn click_on_plain_text_starts_selection_and_toggles_nothing() {
        let mut s = test_state();
        three_groups(&mut s);
        // Absolute line 0 is the first user row ("q1"), never a disclosure.
        let hits = s.conversation_lines_and_hits(80).1;
        assert!(hits.iter().all(|(line, _)| *line != 0));
        let row = screen_row_of(&s, 0);
        click(&mut s, 1, row);
        assert!(
            expanded_flags(&s).iter().all(|(_, e)| !e),
            "no group toggled by a text-row click"
        );
        assert!(
            s.conv.selection.anchor.is_some(),
            "text click begins a selection"
        );
    }

    #[test]
    fn running_group_has_disclosure_before_and_after_it_finishes() {
        let mut s = test_state();
        s.transcript.push_user("q".into());
        s.transcript.push_tool_started(
            ToolCallId::new("r1"),
            "run_command".into(),
            r#"{"program":"cargo"}"#.into(),
            false,
            0,
            None,
            None,
        );
        let running_idx = s.transcript.items().len() - 1;
        let hits = s.conversation_lines_and_hits(80).1;
        assert!(
            hits.iter().any(|(_, i)| *i == running_idx),
            "a running receipt is clickable: {hits:?}"
        );
        s.transcript
            .complete_tool(&ToolCallId::new("r1"), true, "ok".into(), 10, None);
        // Member completion alone is NOT history: the group is still open
        // (the model may stream another call). No disclosure yet.
        let hits = s.conversation_lines_and_hits(80).1;
        assert!(
            hits.iter().any(|(_, i)| *i == running_idx),
            "an open receipt remains clickable after member completion: {hits:?}"
        );
        // The group closing (next conversation item) is what commits it.
        s.transcript.push_user("next".into());
        let hits = s.conversation_lines_and_hits(80).1;
        assert!(
            hits.iter().any(|(_, i)| *i == running_idx),
            "a closed settled group becomes the clickable disclosure: {hits:?}"
        );
    }

    #[test]
    fn resize_rebuilds_hit_rows_and_click_still_lands() {
        let mut s = test_state();
        three_groups(&mut s);
        let hits = s.conversation_lines_and_hits(80).1;
        let row = screen_row_of(&s, hits[1].0);
        click(&mut s, 1, row);
        let item_b = hits[1].1;

        // Narrow the viewport — wraps change, the hit map must follow.
        s.conv.rect = Some((0, 2, 60, 30));
        s.conv.plain.clear();
        s.conv.plain_layout.clear();
        s.conv.plain_width = 0;
        let hits = s.conversation_lines_and_hits(60).1;
        let (line_b, _) = *hits.iter().find(|(_, i)| *i == item_b).unwrap();
        let row = screen_row_of(&s, line_b);
        click(&mut s, 1, row);
        assert!(
            expanded_flags(&s).iter().all(|(_, e)| !e),
            "post-resize click targets the same group (collapses it)"
        );
    }

    #[test]
    fn user_expanded_group_survives_new_transcript_events() {
        let mut s = test_state();
        three_groups(&mut s);
        let hits = s.conversation_lines_and_hits(80).1;
        let (line_b, item_b) = hits[1];
        let row = screen_row_of(&s, line_b);
        click(&mut s, 1, row);

        s.transcript.push_user("next question".into());
        finished_tool(&mut s, "d1", "grep", r#"{"pattern":"y"}"#);
        let flags = expanded_flags(&s);
        assert!(
            flags.iter().any(|(i, e)| *i == item_b && *e),
            "streaming new events must not auto-collapse a user-opened group: {flags:?}"
        );
    }
}

#[cfg(test)]
mod final_nav_tests {
    use super::*;
    use crate::state::Boot;
    use leveler_client_protocol::{MessageId, SessionId};

    fn state() -> AppState {
        let mut s = AppState::new(
            crate::theme::Theme::no_color(),
            Boot {
                session_id: SessionId::new("s1"),
                user: "u".into(),
                version: "0.1.0".into(),
                show_welcome: false,
                draft_path: None,
                history_path: None,
                context_window: 200_000,
                locale: crate::i18n::Locale::Zh,
                untrusted_config: Vec::new(),
                model_notice: None,
                thinking: None,
            },
        );
        s.size = (80, 24);
        // 12 conversation rows, like 80×24 paints after chrome.
        s.conv.rect = Some((2, 3, 76, 12));
        s
    }

    #[test]
    fn background_page_mouse_selects_rows_and_scrolls_each_pane() {
        let mut s = state();
        for id in ["bg-one", "bg-two"] {
            let mut chrome = crate::state::BackgroundTaskChrome::running(id, 0);
            chrome.output = (0..60).map(|n| format!("log-{n}\n")).collect();
            s.background_task_labels.insert(id.into(), chrome);
        }
        crate::activity::open_background_list(&mut s);
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 24)).unwrap();
        terminal.draw(|f| crate::render::render(f, &mut s)).unwrap();
        let second = crate::activity::background_job_list(&s)
            .rows()
            .nth(1)
            .unwrap()
            .id
            .as_key()
            .to_string();
        let first = crate::activity::background_job_list(&s)
            .rows()
            .next()
            .unwrap()
            .id
            .as_key()
            .to_string();
        // The card is inset, so a hardcoded column can miss it. The hit
        // rects are the ones the page published for this frame.
        let list_hit = s
            .background_list_hits
            .iter()
            .find(|(_, id)| id == &second)
            .map(|(rect, _)| *rect)
            .expect("the second job is painted");
        let output = s.background_output_rect.expect("the log pane is painted");
        handle_mouse(
            &mut s,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: list_hit.x,
                row: list_hit.y,
                modifiers: KeyModifiers::NONE,
            },
        );
        assert_eq!(s.background_list_selected.as_deref(), Some(second.as_str()));
        handle_mouse(
            &mut s,
            MouseEvent {
                kind: MouseEventKind::ScrollUp,
                column: list_hit.x,
                row: list_hit.y,
                modifiers: KeyModifiers::NONE,
            },
        );
        assert_eq!(s.background_list_selected.as_deref(), Some(first.as_str()));
        handle_mouse(
            &mut s,
            MouseEvent {
                kind: MouseEventKind::ScrollUp,
                column: output.x,
                row: output.y,
                modifiers: KeyModifiers::NONE,
            },
        );
        assert_eq!(
            s.background_list_focus,
            crate::activity::BackgroundPane::Output
        );
        assert!(!crate::activity::background_task_view(&s, &first).follow);
    }

    fn say(s: &mut AppState, id: &str, text: &str) {
        let m = MessageId::new(id);
        reduce(
            s,
            Action::Runtime(RuntimeEvent::AssistantMessageStarted {
                message_id: m.clone(),
            }),
        );
        reduce(
            s,
            Action::Runtime(RuntimeEvent::AssistantTextDelta {
                message_id: m.clone(),
                delta: text.into(),
            }),
        );
        reduce(
            s,
            Action::Runtime(RuntimeEvent::AssistantMessageCompleted { message_id: m }),
        );
    }

    #[test]
    fn page_keys_reach_every_code_line_after_resize() {
        for case in crate::code_block::visibility_fixtures::cases() {
            let mut s = state();
            s.transcript.push_user("OTHER-MESSAGE-BEFORE".into());
            say(&mut s, "code", &case.markdown);
            reduce(&mut s, Action::Runtime(RuntimeEvent::TurnCompleted));
            s.transcript.push_user("OTHER-MESSAGE-AFTER".into());
            crate::code_block::visibility_fixtures::assert_paging(&mut s, case.name);
            let text: String = s
                .conversation_lines(44)
                .iter()
                .map(crate::selection::line_to_plain)
                .collect();
            assert!(text.contains("OTHER-MESSAGE-BEFORE"));
            assert!(text.contains("OTHER-MESSAGE-AFTER"));
        }
    }

    fn ctrl_g() -> KeyEvent {
        KeyEvent::new(KeyCode::Char('g'), KeyModifiers::CONTROL)
    }

    /// The Final's first line must be on screen after Ctrl+G, and the viewport
    /// must be pinned (a deliberate jump, not a re-follow).
    #[test]
    fn ctrl_g_lands_on_the_final_answer_start() {
        let mut s = state();
        s.transcript.push_user("长任务".into());
        for i in 0..40 {
            s.transcript.push_note(format!("filler {i}"));
        }
        say(&mut s, "f1", "## 总结\n\n完成了这次改动。");
        reduce(&mut s, Action::Runtime(RuntimeEvent::TurnCompleted));

        let width = crate::conversation::geometry::content_width(&s);
        let height = crate::conversation::geometry::viewport_height(&s);
        let anchor = s.final_answer_anchor(width).expect("a Final answer exists");
        let total = crate::conversation::build::conversation_line_count(&s, width);
        let max_scroll = crate::conversation::geometry::max_scroll(total, height);
        assert!(
            anchor > max_scroll,
            "precondition: the Final start is off the live edge ({anchor} > {max_scroll})"
        );

        reduce(&mut s, Action::Key(ctrl_g()));

        assert!(!s.conv.auto_scroll, "jump pins auto-follow");
        assert_eq!(s.conv.scroll, anchor.saturating_sub(1).min(max_scroll));
        assert!(
            s.conv.scroll <= anchor && anchor < s.conv.scroll + height.max(1),
            "Final start {anchor} must be inside [{}, {})",
            s.conv.scroll,
            s.conv.scroll + height.max(1)
        );
        assert_eq!(
            s.notification.as_ref().map(|n| n.message.as_str()),
            Some(s.t().final_nav)
        );
    }

    /// With no Final yet the key must explain itself, not move anything.
    #[test]
    fn ctrl_g_without_a_final_is_a_no_op_with_a_notice() {
        let mut s = state();
        s.transcript.push_user("还在进行".into());
        s.transcript.push_note("filler".into());
        s.conv.auto_scroll = false;
        s.conv.scroll = 0;
        let before = s.conv.scroll;
        reduce(&mut s, Action::Key(ctrl_g()));
        assert_eq!(s.conv.scroll, before, "no Final: nothing to jump to");
        assert_eq!(
            s.notification.as_ref().map(|n| n.message.as_str()),
            Some(s.t().final_nav_empty)
        );
    }
}

/// Whether a terminal is one where the live client asks the runtime for a
/// generated one-line review.
///
/// This is the same set the turn-end trigger uses. A reopened session must use
/// it too: otherwise a yield/failure/cancellation would gain a review on the
/// next open that the live turn never showed.
pub(crate) fn terminal_allows_generated_recap(status: crate::transcript::TurnEndStatus) -> bool {
    matches!(
        status,
        crate::transcript::TurnEndStatus::Completed
            | crate::transcript::TurnEndStatus::CompletedPartiallyUnverified
            | crate::transcript::TurnEndStatus::CompletedWithWarnings
            | crate::transcript::TurnEndStatus::Answered
            | crate::transcript::TurnEndStatus::AnsweredUnregistered
    )
}

#[cfg(test)]
mod tool_group_elapsed_tests;

#[cfg(test)]
mod blocked_terminal_tests;
#[cfg(test)]
mod turn_usage_tests;
