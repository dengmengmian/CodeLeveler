//! Conversation interaction: what a screen cell MEANS, and the state ops
//! interactions perform (scroll, selection edge auto-scroll, plain cache).
//!
//! The reducer asks `hit_test` for the semantic target of a click and then
//! decides policy (toggle / open / select). It never re-derives which row is
//! a disclosure, where the bottom padding starts, or how the viewport is
//! scrolled — those facts live here and in `geometry`.

use crate::state::AppState;

use super::geometry;

/// Rows near the viewport edge that arm continuous scroll while selecting.
const SELECTION_EDGE_ROWS: u16 = 2;

/// Identity of one foldable tool-summary row. A receipt line and a group
/// disclosure toggle through different owners (`toggle_span_receipt` vs
/// `toggle_fold`), so the identity carries that distinction instead of a
/// shared item index that could name the wrong entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SummaryTarget {
    Receipt { item: usize, call: usize },
    Disclosure { item: usize },
}

/// Transient pointer hover over a tool summary: the screen cell that moved
/// there and the target it resolved to. Validation at paint time compares the
/// target currently under the cell, so scrolling, resizing, or a layout shift
/// cannot leave a stale highlight behind.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SummaryHover {
    pub column: u16,
    pub row: u16,
    pub target: SummaryTarget,
}

/// A resolved tool-summary row: where it is painted and whether its details
/// are currently open. `expanded` is read from the fold owner's authoritative
/// state at resolution time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SummaryHit {
    pub line: usize,
    pub target: SummaryTarget,
    pub expanded: bool,
}

/// Whether the Conversation viewport currently accepts summary hover/focus
/// affordances. Other screens, the side thread, an overlay, an open search or
/// an active text selection all own the screen instead.
pub(crate) fn summary_interaction_active(state: &AppState) -> bool {
    state.active_screen == crate::screen::Screen::Conversation
        && state.surface == crate::btw::SurfaceFocus::Main
        && state.overlay.is_none()
        && state.history_search.is_none()
        && !state.completion.open
        && !state.conv.selection.is_active()
}

/// The tool summary under screen cell `(column, row)`, if the cell is inside
/// the painted Conversation viewport and maps to a foldable tool-summary row.
/// Non-conversation rows (prose, prompts, failures, thoughts, user shells)
/// return `None` so they never advertise a disclosure.
pub(crate) fn summary_hit_at_screen(state: &AppState, column: u16, row: u16) -> Option<SummaryHit> {
    let (rx, ry, rw, rh) = state.conv.rect?;
    if rw == 0 || rh == 0 {
        return None;
    }
    if column < rx || column >= rx.saturating_add(rw) || row < ry || row >= ry.saturating_add(rh) {
        return None;
    }
    if let Some((bx, by, bw, bh)) = state.conv.scroll_bottom_rect
        && column >= bx
        && column < bx.saturating_add(bw)
        && row >= by
        && row < by.saturating_add(bh)
    {
        return None;
    }
    let pos = geometry::screen_to_content(state, column, row)?;
    state.tool_summary_at(geometry::content_width(state), pos.row)
}

/// Resolve a `Moved` pointer sample to the hover state the viewport should
/// remember, or `None` when the cell is not over a foldable tool summary.
pub(crate) fn summary_hover_candidate(
    state: &AppState,
    column: u16,
    row: u16,
) -> Option<SummaryHover> {
    if !summary_interaction_active(state) {
        return None;
    }
    let hit = summary_hit_at_screen(state, column, row)?;
    Some(SummaryHover {
        column,
        row,
        target: hit.target,
    })
}

/// The semantic target under a Conversation screen cell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Hit {
    /// A tool call's row → that call. Clicking toggles its output; stopping
    /// is the contextual `x` on the focused row.
    Command { item: usize, call: usize },
    /// A receipt spanning calls inside one mixed semantic group.
    Receipt { item: usize, call: usize },
    /// A tool-disclosure header row → the transcript item to toggle.
    Disclosure { item: usize },
    /// A row containing an http(s) URL under the pointer. Carries the content
    /// position too: without a modifier the same cell may begin a selection.
    Url {
        url: String,
        pos: crate::selection::TextPos,
    },
    /// Plain content — selectable text.
    Text(crate::selection::TextPos),
    /// Not mappable (no rect yet / zero-sized viewport).
    Outside,
}

/// Resolve the semantic target at screen (col, row). Assumes `ensure_plain`
/// ran for the current width (URL detection reads the plain cache).
///
/// Precedence is part of the product contract: a disclosure row toggles even
/// if its text happens to contain a URL.
pub fn hit_test(state: &AppState, col: u16, row: u16) -> Hit {
    let Some(pos) = geometry::screen_to_content(state, col, row) else {
        return Hit::Outside;
    };
    // A command row owns its own disclosure, ahead of its group's.
    if let Some(hit) = state.command_hit_at(geometry::content_width(state), pos.row) {
        if hit.receipt {
            return Hit::Receipt {
                item: hit.item,
                call: hit.call,
            };
        }
        return Hit::Command {
            item: hit.item,
            call: hit.call,
        };
    }
    if let Some(item) = state.disclosure_item_at(geometry::content_width(state), pos.row) {
        return Hit::Disclosure { item };
    }
    if let Some(url) = url_at(state, pos) {
        return Hit::Url { url, pos };
    }
    Hit::Text(pos)
}

/// The http(s) URL under display column `pos.col` of plain line `pos.row`.
pub fn url_at(state: &AppState, pos: crate::selection::TextPos) -> Option<String> {
    crate::url_link::url_at(state.conv.plain.get(pos.row)?, pos.col)
}

/// Rebuild the plain-text projection if it is missing or was built for a
/// different width. Backs selection extraction and URL hit-testing.
pub fn ensure_plain(state: &mut AppState) {
    let width = geometry::content_width(state);
    if state.conv.plain_width == width && !state.conv.plain.is_empty() {
        return;
    }
    let (plain, layout) = state.conversation_plain(width);
    state.conv.plain = plain;
    state.conv.plain_layout = layout;
    state.conv.plain_width = width;
}

/// Scroll by `delta` lines (negative = up). Scrolling up leaves auto-follow;
/// reaching the bottom re-enables it and clears the unread badge.
pub fn scroll_by(state: &mut AppState, delta: i32) {
    state.conv.summary_hover = None;
    let height = geometry::viewport_height(state);
    let width = geometry::content_width(state);
    let total = crate::conversation::build::conversation_line_count(state, width);
    let max_scroll = geometry::max_scroll(total, height);
    if delta < 0 {
        state.conv.auto_scroll = false;
        state.conv.scroll = state
            .conv
            .scroll
            .saturating_sub((-delta) as usize)
            .min(max_scroll);
    } else {
        let next = (state.conv.scroll + delta as usize).min(max_scroll);
        state.conv.scroll = next;
        if next >= max_scroll {
            state.conv.auto_scroll = true;
            state.conv.unread = 0;
        }
    }
}

/// Scroll during text selection: never re-enable auto-follow (streaming must
/// not yank the viewport while the user is still choosing text).
pub fn scroll_pinned_by(state: &mut AppState, delta: i32) {
    if delta == 0 {
        return;
    }
    state.conv.summary_hover = None;
    let height = geometry::viewport_height(state);
    let width = geometry::content_width(state);
    let total = crate::conversation::build::conversation_line_count(state, width);
    let max_scroll = geometry::max_scroll(total, height);
    state.conv.auto_scroll = false;
    if delta < 0 {
        state.conv.scroll = state
            .conv
            .scroll
            .saturating_sub((-delta) as usize)
            .min(max_scroll);
    } else {
        state.conv.scroll = (state.conv.scroll + delta as usize).min(max_scroll);
    }
}

/// Return the viewport to the live edge (auto-follow resumes).
pub fn jump_to_live_edge(state: &mut AppState) {
    state.conv.summary_hover = None;
    state.conv.auto_scroll = true;
    state.conv.unread = 0;
    let height = geometry::viewport_height(state);
    let width = geometry::content_width(state);
    let total = crate::conversation::build::conversation_line_count(state, width);
    state.conv.scroll = geometry::max_scroll(total, height);
}

/// Fold or open one transcript entry, keeping the reader's place.
///
/// The line at the viewport's top edge is the anchor: whatever the reader has
/// at the top of the screen is what they are reading, so it must still be there
/// afterwards. The fold grows or shrinks the entry the reader clicked, which
/// moves every line below it, so the scroll offset absorbs exactly that shift.
///
/// While auto-following there is no position to keep — the viewport is the live
/// edge, and folding the newest entry should simply show its new body.
///
/// Returns the entry's new expand state, or `None` when it is not foldable.
pub fn toggle_fold(state: &mut AppState, item: usize) -> Option<bool> {
    let anchor = reading_anchor(state);

    // A view-time process run is folded by its own presentation state; a
    // single entry folds through its block. Both resolve the SAME item index,
    // so a click on a receipt can never describe a different entry.
    let expanded = match super::build::toggle_process_fold(state, item) {
        Some(expanded) => expanded,
        None => state.transcript.toggle_item_display(item)?.is_expanded(),
    };

    restore_reading_anchor(state, anchor);
    // The plain-text projection backs selection and URL hit-testing; the fold
    // changed the lines under it, so it must be rebuilt on next use.
    state.conv.plain.clear();
    state.conv.plain_layout.clear();
    state.conv.plain_width = 0;
    Some(expanded)
}
/// Toggle one child without changing its parent or the reader's position.
pub fn toggle_call(state: &mut AppState, item: usize, call: usize) -> Option<bool> {
    let anchor = reading_anchor(state);
    let expanded = state.transcript.toggle_call_at(item, call)?;
    restore_reading_anchor(state, anchor);
    state.conv.plain.clear();
    state.conv.plain_layout.clear();
    state.conv.plain_width = 0;
    Some(expanded)
}

/// A painted source identity and its row offset, independent of neighboring folds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ReadingAnchor {
    item: usize,
    call: Option<leveler_client_protocol::ToolCallId>,
    receipt: bool,
    offset: usize,
}

/// Capture the visible item before a presentation boundary changes its height.
/// Streaming deltas do not use this: projection still follows painted frames.
pub(crate) fn reading_anchor(state: &AppState) -> Option<ReadingAnchor> {
    if state.conv.auto_scroll {
        None
    } else {
        top_of_viewport(state, geometry::content_width(state))
    }
}

/// Keep the same item and row at the top after a fold or runtime boundary.
pub(crate) fn restore_reading_anchor(state: &mut AppState, anchor: Option<ReadingAnchor>) {
    let Some(ReadingAnchor {
        item,
        call,
        receipt,
        offset,
    }) = anchor
    else {
        return;
    };
    let width = geometry::content_width(state);
    if let Some(call) = call {
        let sources = state.conversation_build(width).5;
        if let Some(source) = sources.iter().find(|source| {
            source.call.as_ref() == Some(&call)
                && source.receipt == receipt
                && source.end > source.start + offset
        }) {
            state.conv.scroll = source.start + offset;
            return;
        }
    }
    if let Some((start, end)) = state.item_span(item, width) {
        state.conv.scroll = start + offset.min(end.saturating_sub(start));
    }
}

/// Capture the exact painted source, so expanding an earlier call in the same
/// semantic group does not move the diff or command currently being read.
fn top_of_viewport(state: &AppState, width: usize) -> Option<ReadingAnchor> {
    let height = geometry::viewport_height(state);
    let (lines, _, _, _, spans, sources, _) = state.conversation_build(width);
    let painted = geometry::effective_scroll(state.conv.scroll, false, lines.len(), height);
    if let Some(source) = sources
        .iter()
        .rev()
        .find(|source| source.start <= painted && painted < source.end)
    {
        return Some(ReadingAnchor {
            item: source.item,
            call: source.call.clone(),
            receipt: source.receipt,
            offset: painted - source.start,
        });
    }
    let item = spans
        .iter()
        .rposition(|(start, end)| start < end && *start <= painted)?;
    Some(ReadingAnchor {
        item,
        call: None,
        receipt: false,
        offset: painted - spans[item].0,
    })
}

/// Accelerate scroll while the pointer stays in an edge hot zone.
pub fn edge_scroll_step(streak: u32) -> usize {
    match streak {
        0..=2 => 1,
        3..=6 => 2,
        7..=12 => 3,
        _ => 5,
    }
}

/// Top / bottom Conversation rows (or outside those edges) drive auto-scroll
/// while dragging a selection.
pub fn update_selection_edge(state: &mut AppState, col: u16, row: u16) {
    let Some((rx, ry, rw, rh)) = state.conv.rect else {
        state.conv.selection_edge_dir = 0;
        state.conv.selection_edge_streak = 0;
        return;
    };
    if rh == 0 {
        state.conv.selection_edge_dir = 0;
        return;
    }
    // Horizontally outside the conversation: stop edge scroll (still may clamp select).
    let in_x = col >= rx && col < rx.saturating_add(rw);
    if !in_x {
        state.conv.selection_edge_dir = 0;
        state.conv.selection_edge_streak = 0;
        return;
    }
    let edge = SELECTION_EDGE_ROWS.min(rh);
    let top_end = ry.saturating_add(edge.saturating_sub(1));
    let bottom_start = ry.saturating_add(rh.saturating_sub(edge));
    let dir = if row <= top_end || row < ry {
        -1
    } else if row >= bottom_start || row >= ry.saturating_add(rh) {
        1
    } else {
        0
    };
    if dir == 0 {
        state.conv.selection_edge_dir = 0;
        state.conv.selection_edge_streak = 0;
    } else if state.conv.selection_edge_dir != dir {
        state.conv.selection_edge_dir = dir;
        state.conv.selection_edge_streak = 0;
    }
}

/// Stop continuous edge scroll (button released / selection cleared).
pub fn clear_selection_drag(state: &mut AppState) {
    state.conv.selection_edge_dir = 0;
    state.conv.selection_edge_streak = 0;
    state.conv.selection_last_mouse = None;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn completed_thought_toggle_preserves_the_visible_viewport_anchor() {
        let mut state = AppState::new(
            crate::theme::Theme::no_color(),
            crate::state::Boot {
                session_id: leveler_client_protocol::SessionId::new("anchor"),
                user: "u".into(),
                version: "test".into(),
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
        state.size = (80, 24);
        state.conv.rect = Some((0, 2, 80, 5));
        state.transcript.push_user("history\n".repeat(40));
        state.transcript.append_thought("hidden reasoning");
        state.transcript.finish_thought(Some(400));
        state.transcript.push_note("tail\n".repeat(40));
        let (start, end) = state.item_span(1, 80).unwrap();
        assert_eq!(end - start, 0, "collapsed completed reasoning has no row");
        state.conv.auto_scroll = false;
        state.conv.scroll = start;
        let anchor = top_of_viewport(&state, 80);
        assert!(anchor.is_some());
        let before = crate::conversation::build::conversation_line_count(&state, 80);
        toggle_fold(&mut state, 1);
        let (start_after, end_after) = state.item_span(1, 80).unwrap();
        assert_eq!(end_after - start_after, 0, "reasoning remains zero-height");
        assert_eq!(
            crate::conversation::build::conversation_line_count(&state, 80),
            before
        );
        assert_eq!(state.conv.scroll, start);
        assert_eq!(top_of_viewport(&state, 80), anchor);
    }
}
