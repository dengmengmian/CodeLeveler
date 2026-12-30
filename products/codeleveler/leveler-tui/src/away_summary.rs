//! When to ask for the one-line turn recap.
//!
//! The recap is a transcript row. The next-step suggestion is ghost text in
//! the composer. They are separate model calls and neither one cancels the
//! other. A new turn drops a recap that has not arrived yet. Typing does not:
//! the row is about the turn that just finished, not about the draft.

use leveler_client_protocol::{ClientCommand, RuntimeStatus};

use crate::action::Effect;
use crate::screen::Screen;
use crate::state::AppState;

/// Ask for a recap of the conversation now on screen.
///
/// Skips when one is already in flight, or when this turn already showed a
/// structured goal recap. Those are the same `※ 回顾` row; a second call would
/// only repeat it.
pub fn request(state: &mut AppState) -> Option<Effect> {
    // A Bot conversation has no unlabelled post-turn recall/suggestion model
    // call: an idle Bot must produce zero automatic model requests.
    if state
        .session_identity
        .as_ref()
        .is_some_and(|identity| identity.kind == "bot")
    {
        return None;
    }
    if state.away_summary_pending || state.is_busy() {
        return None;
    }
    // A turn that already has a recap — the structured goal recap the turn
    // terminal pushed, or a review replayed from history — must not ask a
    // second time. Rows that belong to the same turn (a review card, a shell
    // execution, a note) can follow the recap, so identity is the current
    // turn segment, not the last item.
    if state.transcript.current_turn_has_recap() {
        return None;
    }
    state.away_summary_pending = true;
    Some(Effect::Send(ClientCommand::RequestAwaySummary {
        session_id: state.session_id.clone(),
    }))
}

/// Ask for a recap that became due while the conversation view was hidden.
/// The user is looking at the conversation again, it is idle, and the last
/// settled turn is a successful one; a structured recap or durable replayed
/// recap already covers it.
pub fn pending_request(state: &mut AppState) -> Option<Effect> {
    if state.active_screen != Screen::Conversation
        || state.status != RuntimeStatus::Idle
        || state.is_busy()
    {
        return None;
    }
    if !state
        .transcript
        .last_turn_end()
        .is_some_and(|turn| crate::reducer::terminal_allows_generated_recap(turn.status))
    {
        return None;
    }
    request(state)
}

pub fn cancel(state: &mut AppState) {
    state.away_summary_pending = false;
}
