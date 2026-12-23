//! The Conversation viewport component: paints the visible window of the
//! built lines into its rect, publishes the authoritative rect for geometry,
//! and draws the scroll-to-bottom affordance. Scroll math comes from
//! `geometry`; line content from `build` — this file only paints.

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use unicode_width::UnicodeWidthStr;

use crate::state::AppState;
use crate::transcript::TranscriptItem;

/// Gap between a summary's text and its hover/focus hint. The hint is painted
/// only when this gap and the hint fit inside the content width; the summary
/// itself is never re-wrapped to make room.
const SUMMARY_HINT_GAP: usize = 4;

/// Paint the transient disclosure affordance (row highlight + trailing
/// expand/collapse hint) on the painted window copy of tool-summary rows.
///
/// Hover state is validated against the frame's authoritative projection: the
/// cell that triggered hover must still map to the same summary target, or the
/// state is dropped. The projection, line count, wrapping and scroll are never
/// touched, so hovering cannot move the layout.
fn paint_summary_affordances(
    state: &mut AppState,
    content: Rect,
    scroll: usize,
    lines: &mut [Line<'static>],
) -> Vec<usize> {
    use crate::conversation::interaction::{SummaryHit, summary_hit_at_screen};

    if !crate::conversation::interaction::summary_interaction_active(state) {
        state.conv.summary_hover = None;
        return Vec::new();
    }
    let width = crate::conversation::geometry::content_width(state);
    let height = content.height as usize;
    let mut hits: Vec<SummaryHit> = Vec::new();
    let mut hover_target = None;
    if let Some(hover) = state.conv.summary_hover.clone() {
        match summary_hit_at_screen(state, hover.column, hover.row) {
            Some(hit) if hit.target == hover.target => {
                hover_target = Some(hit.target);
                hits.push(hit);
            }
            // Scroll, resize, or a layout shift moved the target out from
            // under the pointer: drop the stale hover state.
            _ => state.conv.summary_hover = None,
        }
    }
    if state.conv.keyboard_focus
        && state.workbench_focus == crate::state::WorkbenchFocus::Conversation
        && let Some(hit) = state.keyboard_summary_at(width)
        && hover_target != Some(hit.target)
    {
        hits.push(hit);
    }
    let theme = &state.theme;
    let t = state.t();
    let mut painted_rows = Vec::new();
    for hit in hits {
        let Some(offset) = hit.line.checked_sub(scroll) else {
            continue;
        };
        if offset >= height || offset >= lines.len() {
            continue;
        }
        let Some(line) = lines.get_mut(offset) else {
            continue;
        };
        let label = if hit.expanded {
            t.tool_group_collapse
        } else {
            t.tool_group_expand
        };
        let glyph = if hit.expanded { '\u{25b4}' } else { '\u{25be}' };
        let hint = format!("{label} {glyph}");
        let hint_w = UnicodeWidthStr::width(hint.as_str());
        if line
            .width()
            .saturating_add(SUMMARY_HINT_GAP)
            .saturating_add(hint_w)
            <= width
        {
            line.spans.push(Span::styled(
                format!("{}{hint}", " ".repeat(SUMMARY_HINT_GAP)),
                Style::default().fg(theme.text.secondary),
            ));
        }
        painted_rows.push(offset);
    }
    painted_rows
}

/// Highlight the full content width of each row carrying a summary hint.
/// Applied after the paragraph paints the window so the cells past the text
/// join the same quiet band; the summary's own inks stay untouched.
fn paint_summary_row_band(frame: &mut Frame, state: &AppState, rows: &[usize], content: Rect) {
    if rows.is_empty() || state.theme.is_monochrome() {
        return;
    }
    let bg = state.theme.surface.hover;
    let buf = frame.buffer_mut();
    for &offset in rows {
        let y = content.y.saturating_add(offset as u16);
        if y >= content.y.saturating_add(content.height) {
            continue;
        }
        for x in content.x..content.right() {
            if let Some(cell) = buf.cell_mut((x, y)) {
                cell.set_style(Style::default().bg(bg));
            }
        }
    }
}

/// Animate the rail of every running Thought visible in this window.
///
/// `all` is the projection this frame painted and `item_spans` its per-item
/// line spans, so a Thought's rows come from the same build that produced the
/// window. The sweep is computed over the Thought's WHOLE rail and each
/// covered row is then painted only if the window shows it — the highlight is
/// a function of the rail, never of the viewport, so scrolling cannot move it
/// along the rail.
fn paint_live_reasoning_rail(
    state: &AppState,
    all: &[Line<'static>],
    item_spans: &[(usize, usize)],
    scroll: usize,
    lines: &mut [Line<'static>],
) {
    if !state.live_animation {
        return;
    }
    let window_end = scroll + lines.len();
    for (index, item) in state.transcript.items().iter().enumerate() {
        let TranscriptItem::Thought(block) = item else {
            continue;
        };
        // Only a RUNNING Thought animates: a completed or interrupted segment
        // has stopped, and a collapsed one paints no body to sweep.
        if block.done || block.display.is_collapsed() {
            continue;
        }
        let Some(&(start, end)) = item_spans.get(index) else {
            continue;
        };
        if end <= scroll || start >= window_end || end > all.len() {
            continue;
        }
        let mut rail_rows = crate::render::reasoning_rail_rows(&all[start..end]);
        for row in &mut rail_rows {
            *row += start;
        }
        crate::render::paint_reasoning_rail(
            lines,
            scroll,
            &rail_rows,
            &state.theme,
            state.motion_clock,
        );
    }
}

/// Animate the left rail and status glyph of every running local command in
/// this window. Style-only over the already-built lines: the record's height,
/// wrapping and hit rows never change, and the animation is defined by elapsed
/// time so a burst of output cannot speed it up.
fn paint_live_shell_rail(
    state: &AppState,
    item_spans: &[(usize, usize)],
    scroll: usize,
    lines: &mut [Line<'static>],
) {
    if !state.live_animation {
        return;
    }
    let level =
        crate::motion::breath_level(state.motion_clock, crate::shell_render::SHELL_BREATH_PERIOD);
    let color = state.theme.shell.breathe(level);
    let spinner = crate::status_line::spinner_frame((state.motion_clock.as_millis() / 120) as u64);
    let window_end = scroll + lines.len();
    for (index, item) in state.transcript.items().iter().enumerate() {
        let TranscriptItem::UserShell(shell) = item else {
            continue;
        };
        if shell.status != crate::transcript::UserShellStatus::Running {
            continue;
        }
        let Some(&(start, end)) = item_spans.get(index) else {
            continue;
        };
        if end <= scroll || start >= window_end {
            continue;
        }
        for row in start..end.min(scroll + lines.len()) {
            let Some(offset) = row.checked_sub(scroll) else {
                continue;
            };
            let Some(line) = lines.get_mut(offset) else {
                continue;
            };
            if let Some(rail) = line.spans.first_mut() {
                rail.style = rail.style.fg(color);
            }
            // The header's second span is the status glyph.
            if row == start
                && let Some(glyph) = line.spans.get_mut(1)
            {
                glyph.content = format!("{spinner} ").into();
                glyph.style = glyph.style.fg(color);
            }
        }
    }
}

/// Tool rows mark in-flight dots by letting only that span inherit the
/// success foreground. Resolve the ink on the visible copy before selection.
fn paint_live_tool_dots(state: &AppState, lines: &mut [Line<'static>]) {
    let success = state.theme.status.success;
    let animate = state.live_animation
        && state.is_busy()
        && state.runtime_connected
        && !state.turn_cancel_requested
        && !state.theme.is_monochrome();
    let level = if animate {
        crate::motion::breath_level(
            state.motion_clock,
            crate::activity_stream::TOOL_BREATH_PERIOD,
        )
    } else {
        1.0
    };
    let mut ink = Style::default().fg(success);
    if let (Color::Rgb(r, g, b), Color::Rgb(br, bg, bb)) = (success, state.theme.surface.canvas) {
        let mix = |fg: u8, bg: u8| {
            (f32::from(fg) + (f32::from(bg) - f32::from(fg)) * (1.0 - level) * 0.28).round() as u8
        };
        ink = ink.fg(Color::Rgb(mix(r, br), mix(g, bg), mix(b, bb)));
    } else if level < 0.5 {
        ink = ink.add_modifier(Modifier::DIM);
    }
    for line in lines {
        if line.style.fg != Some(success) {
            continue;
        }
        if let Some(dot) = line
            .spans
            .iter_mut()
            .find(|span| span.style.fg.is_none() && matches!(span.content.as_ref(), "● " | "●"))
        {
            dot.style = ink;
            line.style.fg = None;
        }
    }
}

/// Paint the user prompt's band and marker over the projection.
///
/// Both are decoration: the band fills the Transcript content width for every
/// prompt, and the marker is one glyph in the band's reserved gutter. Line
/// content, selection columns, wrapping and clipboard text are exactly what
/// the build produced — copy cannot pick up either. Selected cells keep their
/// own background.
fn paint_user_prompt_decoration(
    frame: &mut Frame,
    state: &AppState,
    item_spans: &[(usize, usize)],
    scroll: usize,
    content: Rect,
) {
    use crate::render::transcript_lines::USER_PROMPT_MARKER;

    if content.width == 0 || content.height == 0 {
        return;
    }
    let theme = &state.theme;
    // NO_COLOR paints no surfaces, so there is no band to draw; the marker
    // alone has to distinguish the prompt from agent prose.
    let band = (!theme.is_monochrome() && theme.surface.prompt != Color::Reset)
        .then_some(theme.surface.prompt);
    let selected = theme.surface.selection;
    let window_end = scroll + content.height as usize;
    let buf = frame.buffer_mut();
    for (index, item) in state.transcript.items().iter().enumerate() {
        let (TranscriptItem::User(_) | TranscriptItem::UserInput(_)) = item else {
            continue;
        };
        let Some(&(start, end)) = item_spans.get(index) else {
            continue;
        };
        if end <= scroll || start >= window_end {
            continue;
        }
        if let Some(band) = band {
            let band_style = Style::default().bg(band);
            for row in start.max(scroll)..end.min(window_end) {
                let y = content.y + (row - scroll) as u16;
                for x in content.x..content.right() {
                    let Some(cell) = buf.cell_mut((x, y)) else {
                        continue;
                    };
                    if cell.bg != selected {
                        cell.set_style(band_style);
                    }
                }
            }
        }
        // The marker opens the prompt's first body row.
        let marker_row = start;
        if marker_row >= scroll && marker_row < window_end && marker_row < end {
            let y = content.y + (marker_row - scroll) as u16;
            if let Some(cell) = buf.cell_mut((content.x, y)) {
                cell.set_symbol(USER_PROMPT_MARKER);
                if cell.bg != selected {
                    cell.set_style(Style::default().fg(theme.accent.secondary));
                }
            }
        }
    }
}

pub fn render(frame: &mut Frame, area: Rect, state: &mut AppState) {
    let content = crate::conversation::geometry::content_rect(area);
    let width = content.width as usize;
    let height = content.height as usize;
    if height == 0 || width == 0 {
        state.conv.rect = None;
        state.conv.scroll_bottom_rect = None;
        state.review_hits.clear();
        state.sent_image_hits.clear();
        state.sent_image_hover = None;
        state.conv.reply_copy.reset_hits();
        return;
    }

    // A width change re-wraps every line, so the row a reader was looking at
    // would silently become a different one. Capture it under the OLD width,
    // publish the new viewport, then put the same transcript row back on top.
    // Only a real reflow pays for this; same-width frames skip the extra build.
    let reflowed = state
        .conv
        .rect
        .is_some_and(|(_, _, previous, _)| previous != content.width);
    let reading = reflowed
        .then(|| crate::conversation::interaction::reading_anchor(state))
        .flatten();
    // Publish before building lines so the empty-state card can size to this
    // viewport (splash is not cached on transcript version).
    state.conv.rect = Some((content.x, content.y, content.width, content.height));
    if let Some(anchor) = reading {
        crate::conversation::interaction::restore_reading_anchor(state, Some(anchor));
    }
    let (all, _hits, _commands, _anchor, item_spans, sources, copy) =
        state.conversation_build(width);
    // Plain text only backs mouse selection / clipboard. Rebuild it from this
    // frame's lines while a selection is live; otherwise clear it (the mouse-down
    // path calls `ensure_conversation_plain`, which rebuilds against current
    // content on demand) so idle frames skip an O(lines) clone per repaint.
    if state.conv.selection.is_active() {
        state.conv.plain = all.iter().map(crate::selection::line_to_plain).collect();
        state.conv.plain_layout = copy.as_ref().clone();
        state.conv.plain_width = width;
    } else if !state.conv.plain.is_empty() {
        state.conv.plain.clear();
        state.conv.plain_layout.clear();
        state.conv.plain_width = 0;
    }

    let total = all.len();
    let max_scroll = crate::conversation::geometry::max_scroll(total, height);
    // Empty-state card is read top-down (brand → commands). Following the
    // live edge would hide the product name on a short terminal.
    let follow = state.conv.auto_scroll && !crate::splash::conversation_is_empty(state);
    let scroll =
        crate::conversation::geometry::effective_scroll(state.conv.scroll, follow, total, height);

    state.tool_gallery.visible(&sources, scroll, content);
    // Publish review-card hit rows from the same projection that paints them.
    // Identity is the durable review id, never a line number a reflow changes.
    state.review_hits.clear();
    for (index, item) in state.transcript.items().iter().enumerate() {
        let TranscriptItem::Review(block) = item else {
            continue;
        };
        let Some(&(start, end)) = item_spans.get(index) else {
            continue;
        };
        for row in start.max(scroll)..end.min(scroll + height) {
            state.review_hits.push((
                content.y + (row - scroll) as u16,
                content.x,
                content.x + content.width,
                block.summary.id.clone(),
            ));
        }
    }
    crate::image_preview::publish_sent_chip_hits(
        state,
        &item_spans,
        scroll,
        content,
        total,
        height,
    );

    // Only the visible window is cloned + highlighted; the rest stays in the Rc.
    let mut lines: Vec<Line> = all
        .iter()
        .enumerate()
        .skip(scroll)
        .take(height)
        .map(|(_, line)| line.clone())
        .collect();

    // A running Thought's rail animates on THIS frame's window only. The
    // projection above is untouched, so history cannot re-wrap, no cache entry
    // is invalidated, and the highlight is style-only: line count, wrap and the
    // scroll anchor are exactly what the projection produced.
    paint_live_reasoning_rail(state, &all, &item_spans, scroll, &mut lines);
    paint_live_shell_rail(state, &item_spans, scroll, &mut lines);
    paint_live_tool_dots(state, &mut lines);
    // A jumped-to search result highlights its query inside the located
    // entry. Style-only, over the same window, so it cannot re-wrap a line.
    crate::find::highlight::paint(state, &item_spans, &sources, scroll, &mut lines);

    super::reply_copy::paint(state, &item_spans, content, scroll, &mut lines);
    let summary_rows = paint_summary_affordances(state, content, scroll, &mut lines);
    let theme = &state.theme;

    // Selection is an explicit user act and owns the ink on the rows it
    // covers, so it is applied after the decorative rail highlight.
    for (offset, line) in lines.iter_mut().enumerate() {
        *line = crate::selection::apply_selection_highlight(
            std::mem::replace(line, Line::from("")),
            scroll + offset,
            &state.conv.selection,
            theme,
        );
    }

    // Real transcripts grow downward from the viewport top. The empty-session
    // splash alone is centered; hit-testing consumes this same geometry policy.
    if lines.len() < height {
        let above = crate::conversation::geometry::painted_top_padding(state, lines.len(), height);
        let mut padded = vec![Line::from(""); above];
        padded.append(&mut lines);
        padded.resize(height, Line::from(""));
        lines = padded;
    }

    frame.render_widget(
        Paragraph::new(lines).style(
            Style::default()
                .bg(theme.surface.canvas)
                .fg(theme.text.primary),
        ),
        content,
    );
    paint_summary_row_band(frame, state, &summary_rows, content);
    paint_user_prompt_decoration(frame, state, &item_spans, scroll, content);

    // Scroll-to-bottom affordance: only when pinned away from live edge.
    // Hide while selecting/copying so the badge cannot cover or steal mouse
    // hits on the text the user is trying to select (was centered on the last
    // row and blocked mid-line copy).
    if max_scroll > 0 && scroll < max_scroll && !state.conv.selection.is_active() {
        let below = max_scroll - scroll;
        let n = state.conv.unread.max(below);
        // The count is CONTENT LINES below the viewport, not messages. Say so:
        // `↓36` read as "36 new messages" when it was really "36 rows".
        let hint = if n > 1 {
            format!(
                " {} ",
                state.t().conv_scroll_below.replace("{}", &n.to_string())
            )
        } else {
            " ↓ ".to_string()
        };
        let hint_w = (hint.chars().count() as u16).max(1).min(area.width);
        // Bottom-right, not center — less likely to sit on prose mid-line.
        let x = area.x.saturating_add(area.width.saturating_sub(hint_w));
        let y = area.y.saturating_add(area.height.saturating_sub(1));
        let btn = Rect {
            x,
            y,
            width: hint_w,
            height: 1,
        };
        state.conv.scroll_bottom_rect = Some((btn.x, btn.y, btn.width, btn.height));
        frame.render_widget(
            Paragraph::new(Span::styled(
                hint,
                Style::default()
                    .fg(theme.accent.primary)
                    .bg(theme.surface.elevated)
                    .add_modifier(Modifier::BOLD),
            )),
            btn,
        );
    } else {
        state.conv.scroll_bottom_rect = None;
    }
    crate::splash::render_native_image(frame, state, content, scroll);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::Boot;
    use crate::theme::Theme;
    use leveler_client_protocol::{RuntimeStatus, SessionId};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::buffer::Buffer;
    use ratatui::style::Color;

    const AREA: Rect = Rect {
        x: 0,
        y: 0,
        width: 60,
        height: 20,
    };

    fn test_state() -> AppState {
        let mut state = AppState::new(
            Theme::dark(),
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
        state.size = (AREA.width, AREA.height);
        state.conv.auto_scroll = true;
        state
    }

    /// A busy turn with one running Thought whose body wraps onto more rows
    /// than the highlight is tall, so a sweep has somewhere to travel.
    fn state_with_live_thought() -> AppState {
        let mut state = test_state();
        state.status = RuntimeStatus::Busy;
        state.transcript.push_user("先推理再回答".into());
        state.transcript.begin_thought();
        state
            .transcript
            .append_thought(&"正在逐条核对 provider catalog 与 pricing 的差异。".repeat(6));
        state
    }

    fn paint(state: &mut AppState, motion_ms: u64) -> Buffer {
        state.motion_clock = std::time::Duration::from_millis(motion_ms);
        let mut terminal = Terminal::new(TestBackend::new(AREA.width, AREA.height)).unwrap();
        terminal.draw(|frame| render(frame, AREA, state)).unwrap();
        terminal.backend().buffer().clone()
    }

    /// A live Thought preceded by more history than the viewport shows, so the
    /// window can be scrolled while the whole Thought stays on screen.
    fn state_with_scrollable_history() -> AppState {
        let mut state = test_state();
        state.status = RuntimeStatus::Busy;
        state.conv.auto_scroll = false;
        for index in 0..20 {
            state.transcript.push_user(format!("历史提问 {index}"));
        }
        state.transcript.begin_thought();
        state
            .transcript
            .append_thought(&"正在逐条核对 provider catalog 与 pricing 的差异。".repeat(6));
        state
    }

    /// Every rail row's `│` cell in paint order, as `(row, ink)`.
    fn rail_inks(buffer: &Buffer) -> Vec<(u16, Color)> {
        let mut out = Vec::new();
        for y in 0..buffer.area.height {
            for x in 0..buffer.area.width {
                let cell = &buffer[(x, y)];
                if cell.symbol() == "│" {
                    out.push((y, cell.fg));
                    break;
                }
            }
        }
        out
    }

    fn buffer_text(buffer: &Buffer) -> String {
        (0..buffer.area.height)
            .map(|y| {
                (0..buffer.area.width)
                    .map(|x| buffer[(x, y)].symbol())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn content() -> Rect {
        crate::conversation::geometry::content_rect(AREA)
    }

    /// The second cell of a wide glyph is covered by that glyph; the terminal
    /// paints both columns with the glyph's style, so its own stored style is
    /// never visible (and TestBackend leaves it untouched).
    fn covered_by_wide(buffer: &Buffer, x: u16, y: u16) -> bool {
        x > 0 && unicode_width::UnicodeWidthStr::width(buffer[(x - 1, y)].symbol()) > 1
    }

    /// Screen row for an absolute content row under this frame's scroll.
    fn painted_y(state: &AppState, absolute: usize, height: usize, total: usize) -> u16 {
        let scroll = crate::conversation::geometry::effective_scroll(
            state.conv.scroll,
            state.conv.auto_scroll,
            total,
            height,
        );
        content().y + (absolute - scroll) as u16
    }

    fn prompt_then_answer(state: &mut AppState) -> (usize, usize, usize, usize) {
        state
            .transcript
            .push_user("第一行用户输入\n\n第三行用户输入".into());
        let id = leveler_client_protocol::MessageId::new("a1");
        state.transcript.begin_assistant(id.clone());
        state.transcript.append_assistant(&id, "答复正文");
        state.transcript.finish_assistant(&id);
        let width = content().width as usize;
        let (u0, u1) = state.item_span(0, width).expect("prompt span");
        let (a0, a1) = state.item_span(1, width).expect("answer span");
        (u0, u1, a0, a1)
    }

    /// A prompt fills the reading width on every row, including internal blank
    /// lines. The answer that follows returns to the canvas.
    #[test]
    fn a_user_prompt_paints_one_continuous_card_and_agent_prose_stays_on_canvas() {
        let mut state = test_state();
        let (u0, u1, a0, a1) = prompt_then_answer(&mut state);
        let band = state.theme.surface.prompt;
        let canvas = state.theme.surface.canvas;
        let height = content().height as usize;
        let total = state.conversation_lines(content().width as usize).len();
        let buffer = paint(&mut state, 0);
        let c = content();
        let mut card: Option<(u16, u16)> = None;
        for row in u0..u1 {
            let y = painted_y(&state, row, height, total);
            let cols: Vec<u16> = (c.x..c.x + c.width)
                .filter(|x| buffer[(*x, y)].bg == band)
                .collect();
            let (first, last) = (*cols.first().expect("card starts"), *cols.last().unwrap());
            assert_eq!(first, c.x, "the card is left-aligned");
            if let Some(expected) = card {
                assert_eq!((first, last), expected, "one width on every row");
            } else {
                card = Some((first, last));
            }
            for x in first..=last {
                // A wide glyph owns the following cell; the terminal paints
                // both columns with the glyph's style, so the covered cell's
                // stored style is irrelevant (TestBackend leaves it alone).
                if covered_by_wide(&buffer, x, y) {
                    continue;
                }
                assert_eq!(
                    buffer[(x, y)].bg,
                    band,
                    "prompt row {row} column {x} must carry the card"
                );
            }
            for x in last + 1..c.x + c.width {
                if covered_by_wide(&buffer, x, y) {
                    continue;
                }
                assert_eq!(
                    buffer[(x, y)].bg,
                    canvas,
                    "prompt row {row} column {x} is outside the card"
                );
            }
            for x in 0..c.x {
                assert_ne!(
                    buffer[(x, y)].bg,
                    band,
                    "the card must not enter the workspace gutter"
                );
            }
        }
        let (first, last) = card.expect("prompt band");
        assert_eq!(
            last - first + 1,
            c.width,
            "the band fills the full reading width"
        );
        for row in a0..a1 {
            let y = painted_y(&state, row, height, total);
            for x in c.x..c.x + c.width {
                if covered_by_wide(&buffer, x, y) {
                    continue;
                }
                assert_eq!(
                    buffer[(x, y)].bg,
                    canvas,
                    "agent prose row {row} must stay on the canvas"
                );
            }
        }
    }

    /// The `❯` is painted once, on the first text row inside the band; it is
    /// not part of any line's text.
    #[test]
    fn the_prompt_marker_aligns_with_agent_prose_and_opens_only_the_first_row() {
        let mut state = test_state();
        let (u0, u1, a0, _) = prompt_then_answer(&mut state);
        let height = content().height as usize;
        let total = state.conversation_lines(content().width as usize).len();
        let buffer = paint(&mut state, 0);
        let c = content();
        let marks: Vec<(u16, u16)> = (0..buffer.area.height)
            .flat_map(|y| (0..buffer.area.width).map(move |x| (x, y)))
            .filter(|(x, y)| buffer[(*x, *y)].symbol() == "❯")
            .collect();
        assert_eq!(marks.len(), 1, "one marker per prompt: {marks:?}");
        let first = painted_y(&state, u0, height, total);
        let continuation = painted_y(&state, u0 + 2, height, total);
        let answer = painted_y(&state, a0, height, total);
        assert_eq!(buffer[(c.x, answer)].symbol(), "答");
        assert_eq!(marks[0], (c.x, first));
        assert_eq!(buffer[(c.x, first)].fg, state.theme.accent.secondary);
        assert_eq!(buffer[(c.x + 1, first)].symbol(), " ");
        assert_eq!(buffer[(c.x + 2, first)].symbol(), "第");
        assert_eq!(buffer[(c.x, continuation)].symbol(), " ");
        assert_eq!(buffer[(c.x + 1, continuation)].symbol(), " ");
        assert_eq!(buffer[(c.x + 2, continuation)].symbol(), "第");
        assert!(u1 > u0 + 2, "fixture must have a continuation row");
    }

    #[test]
    fn a_delivered_prompt_matches_a_regular_prompt_cell_for_cell() {
        use crate::transcript::InputDelivery;
        use leveler_client_protocol::MessageId;

        let mut state = test_state();
        let text = "Start 中文\n[图片 #1]";
        state.transcript.push_user(text.into());
        let id = MessageId::new("steer");
        state
            .transcript
            .push_input(id.clone(), text.into(), InputDelivery::Pending);
        state
            .transcript
            .set_input_state(&id, InputDelivery::Delivered);

        let c = content();
        let width = c.width as usize;
        let height = c.height as usize;
        let (ordinary_start, ordinary_end) = state.item_span(0, width).unwrap();
        let (delivered_start, delivered_end) = state.item_span(1, width).unwrap();
        assert_eq!(
            delivered_end - delivered_start,
            ordinary_end - ordinary_start
        );
        let total = state.conversation_lines(width).len();
        let buffer = paint(&mut state, 0);
        for (regular, steer) in (ordinary_start..ordinary_end).zip(delivered_start..delivered_end) {
            let regular = painted_y(&state, regular, height, total);
            let steer = painted_y(&state, steer, height, total);
            for x in c.x..c.right() {
                assert_eq!(buffer[(x, steer)], buffer[(x, regular)], "column {x}");
            }
        }
    }

    /// A partially visible prompt paints only its visible rows, and nothing
    /// above its span receives the band.
    #[test]
    fn a_scrolled_prompt_band_clips_to_the_viewport() {
        let mut state = test_state();
        let id = leveler_client_protocol::MessageId::new("pre");
        state.transcript.begin_assistant(id.clone());
        state
            .transcript
            .append_assistant(&id, &"前言行。\n".repeat(12));
        state.transcript.finish_assistant(&id);
        state.transcript.push_user("行一\n行二\n行三".into());
        let id = leveler_client_protocol::MessageId::new("post");
        state.transcript.begin_assistant(id.clone());
        state
            .transcript
            .append_assistant(&id, &"后续行。\n".repeat(12));
        state.transcript.finish_assistant(&id);
        let width = content().width as usize;
        let (u0, u1) = state.item_span(1, width).expect("prompt span");
        assert!(u0 > 4, "fixture must leave room above the prompt");
        state.conv.auto_scroll = false;
        state.conv.scroll = u0 - 4;
        let band = state.theme.surface.prompt;
        let canvas = state.theme.surface.canvas;
        let height = content().height as usize;
        let total = state.conversation_lines(width).len();
        let buffer = paint(&mut state, 0);
        let c = content();
        let first = painted_y(&state, u0, height, total);
        let last = painted_y(&state, u1 - 1, height, total);
        for y in first..=last {
            assert_eq!(buffer[(c.x, y)].bg, band, "visible prompt row {y}");
            let row_right = (c.x..c.x + c.width)
                .filter(|x| buffer[(*x, y)].bg == band)
                .next_back()
                .expect("band row");
            assert_eq!(
                row_right - c.x + 1,
                c.width,
                "the prompt band fills the full reading width"
            );
        }
        assert_eq!(buffer[(c.x, first - 1)].bg, canvas, "row above is clean");
        assert_eq!(buffer[(c.x, last + 1)].bg, canvas, "row below is clean");
    }

    /// A light palette uses its own elevated surface, never the dark band.
    #[test]
    fn a_light_prompt_uses_the_light_surface_layer() {
        let mut state = test_state();
        state.theme = Theme::light();
        let (u0, _, _, _) = prompt_then_answer(&mut state);
        let height = content().height as usize;
        let total = state.conversation_lines(content().width as usize).len();
        let buffer = paint(&mut state, 0);
        let c = content();
        let y = painted_y(&state, u0, height, total);
        assert_eq!(buffer[(c.x, y)].bg, Theme::light().surface.prompt);
        assert_ne!(
            buffer[(c.x, y)].bg,
            Theme::dark().surface.prompt,
            "the dark card must not leak into the light theme"
        );
    }

    /// NO_COLOR has no band to paint, so the marker alone must still separate
    /// the prompt from agent prose.
    #[test]
    fn no_color_falls_back_to_the_prompt_marker() {
        let mut state = test_state();
        state.theme = Theme::no_color();
        let (u0, _, _, _) = prompt_then_answer(&mut state);
        let buffer = paint(&mut state, 0);
        assert!(buffer_text(&buffer).contains('❯'), "marker carries the cue");
        let _ = u0;
    }

    /// Live reasoning paints in the conversation; a settled one leaves no row.
    #[test]
    fn live_reasoning_paints_its_rows_and_rail() {
        let mut state = state_with_live_thought();
        assert!(state.transcript.is_thinking());
        for ms in [0, 750, 1499] {
            let buffer = paint(&mut state, ms);
            assert!(
                !rail_inks(&buffer).is_empty(),
                "live reasoning paints its own rail"
            );
            assert!(buffer_text(&buffer).contains("◆"));
        }
    }

    /// Historical display flags cannot create a reasoning body or header.
    #[test]
    fn a_completed_thought_has_no_animated_rail() {
        let mut state = state_with_live_thought();
        state.transcript.finish_thought(Some(2800));
        let index = state.transcript.items().len() - 1;
        state
            .transcript
            .set_item_display(index, crate::fold::DisplayMode::Expanded);
        for ms in [0, 400, 750, 1499] {
            let buffer = paint(&mut state, ms);
            assert!(
                rail_inks(&buffer).is_empty(),
                "reasoning remains hidden after display toggles"
            );
            assert!(!buffer_text(&buffer).contains("◆"));
        }
    }

    /// A collapsed Thought paints no body at all, so it owns no rail to sweep.
    #[test]
    fn a_collapsed_thought_paints_no_rail() {
        let mut state = state_with_live_thought();
        let index = state.transcript.items().len() - 1;
        assert!(
            state
                .transcript
                .set_item_display(index, crate::fold::DisplayMode::Collapsed)
        );
        for ms in [0, 750] {
            assert!(
                rail_inks(&paint(&mut state, ms)).is_empty(),
                "no rail without a body (at {ms}ms)"
            );
        }
    }

    /// Animation settings change the rail's motion, not the rows themselves.
    #[test]
    fn reduced_motion_keeps_the_painted_reasoning_still() {
        let mut state = state_with_live_thought();
        state.live_animation = false;
        let first = paint(&mut state, 0);
        let later = paint(&mut state, 1200);
        assert!(!rail_inks(&first).is_empty());
        assert_eq!(
            buffer_text(&first),
            buffer_text(&later),
            "hidden reasoning has no animation"
        );
        assert!(
            state.transcript.is_thinking(),
            "runtime reasoning fact is preserved"
        );
    }

    /// No animation frame may move a line, re-wrap a row, or shift the anchor:    /// every phase paints the same text over the same projection, and the
    /// projection cache is not invalidated by a repaint.
    #[test]
    fn an_animation_frame_changes_no_line_and_no_scroll() {
        let mut state = state_with_live_thought();
        let width = crate::conversation::geometry::content_rect(AREA).width as usize;
        let height = crate::conversation::geometry::content_rect(AREA).height as usize;

        let (projection, _, _, _, _, _, _) = state.conversation_build(width);
        let total = projection.len();
        let widths: Vec<usize> = projection.iter().map(Line::width).collect();
        let max_scroll = crate::conversation::geometry::max_scroll(total, height);
        let scroll_before = state.conv.scroll;

        let mut baseline: Option<String> = None;
        for ms in [0, 400, 750, 1200, 1499] {
            let painted = paint(&mut state, ms);
            let text = buffer_text(&painted);
            match &baseline {
                Some(previous) => assert_eq!(&text, previous, "text moved at {ms}ms"),
                None => baseline = Some(text),
            }

            let (again, _, _, _, _, _, _) = state.conversation_build(width);
            assert!(
                std::rc::Rc::ptr_eq(&projection, &again),
                "an animation frame must not invalidate the projection at {ms}ms"
            );
            assert_eq!(again.iter().map(Line::width).collect::<Vec<_>>(), widths);
            assert_eq!(
                crate::conversation::geometry::effective_scroll(
                    state.conv.scroll,
                    state.conv.auto_scroll,
                    again.len(),
                    height
                ),
                max_scroll,
                "follow-tail anchor moved at {ms}ms"
            );
            assert_eq!(
                state.conv.scroll, scroll_before,
                "the renderer wrote a scroll"
            );
        }
    }

    /// Hidden reasoning never changes the geometry of a pinned history viewport.
    #[test]
    fn hidden_reasoning_preserves_pinned_history_scroll() {
        let mut state = state_with_scrollable_history();
        let thought = state.transcript.items().len() - 1;
        state
            .transcript
            .set_item_display(thought, crate::fold::DisplayMode::Expanded);
        let content = crate::conversation::geometry::content_rect(AREA);
        let total =
            crate::conversation::build::conversation_line_count(&state, content.width as usize);
        let max_scroll = crate::conversation::geometry::max_scroll(total, content.height as usize);
        assert!(max_scroll > 0, "fixture must be scrollable");
        for scroll in [max_scroll, max_scroll - 1] {
            state.conv.scroll = scroll;
            let before = paint(&mut state, 0);
            let later = paint(&mut state, 750);
            assert!(!rail_inks(&later).is_empty());
            assert_eq!(buffer_text(&before), buffer_text(&later));
            assert_eq!(
                state.conv.scroll, scroll,
                "hidden reasoning never changes pinned scroll"
            );
        }
    }
}
