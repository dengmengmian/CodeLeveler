//! Overlays: modal decision surfaces layered over the conversation .
//!
//! An overlay captures key input while it is open, but the background keeps
//! processing runtime events (the reducer's `apply_runtime` runs regardless).
//! Dismissal never approves anything.
//!
//! On the conversation screen an overlay renders INLINE in the footer (in place
//! of the composer) so the transcript stays visible; on other screens it draws
//! as a centered modal. Both share the same content builder.

pub mod approval;
pub mod clarification;
pub mod definition_trust;
pub mod exit_confirm;
pub mod secret;
pub mod selection;

use ratatui::Frame;
use ratatui::layout::{Constraint, Flex, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use unicode_width::UnicodeWidthStr;

use leveler_client_protocol::ClarificationQuestionKind;

use crate::render::text::{row_window, truncate_display, wrap_with_caret};
use crate::theme::Theme;

pub use approval::{ApprovalOutcome, ApprovalOverlay};
pub use clarification::{ClarificationOutcome, ClarificationOverlay};
pub use definition_trust::{DefinitionTrustOutcome, DefinitionTrustOverlay};
pub use exit_confirm::ExitConfirmOverlay;
pub use secret::{SecretReviewChoice, SecretReviewOverlay, SecurePasteOutcome, SecurePasteOverlay};
pub use selection::{SelectionModel, SelectionOption, SelectionOutcome};

/// An open overlay. Model and mode pickers share the [`SelectionModel`]; the
/// reducer distinguishes them by variant to build the right command.
#[derive(Debug, Clone)]
pub enum Overlay {
    ModelPicker(Box<SelectionModel>),
    /// `/settings` → the global default model. Distinct from
    /// [`Self::ModelPicker`] because only this choice persists configuration.
    DefaultModelPicker(Box<SelectionModel>),
    ModePicker(Box<SelectionModel>),
    /// Named TUI palettes (`auto` / `dark` / `light` / `high-contrast`).
    ThemePicker(Box<SelectionModel>),
    /// `/collab` — chat / plan / goal.
    CollabPicker(Box<SelectionModel>),
    Approval(Box<ApprovalOverlay>),
    /// The agent asked the user a question mid-task (spec §35).
    Clarification(Box<ClarificationOverlay>),
    /// A running tool needs the user to admit untrusted definition content
    /// before it can continue. Distinct from a permission approval: the
    /// options and the durable effect are about content trust.
    DefinitionTrust(Box<DefinitionTrustOverlay>),
    /// Shown when attachments are present but the model has no vision (spec §42).
    UnsupportedMedia(Box<SelectionModel>),
    /// Pick a conversation checkpoint to restore (spec §68).
    CheckpointPicker(Box<SelectionModel>),
    /// Second, explicit confirmation of a destructive restore. The checkpoint
    /// id is the non-cancel row's key, so a moved list cannot redirect it.
    ConfirmCheckpointRestore(Box<SelectionModel>),
    /// Confirm deleting a stored session. Deleting is irreversible, so it takes
    /// an explicit choice rather than firing on the first `d`.
    ConfirmSessionDelete(Box<SelectionModel>),
    /// A schedule-page decision: deleting a definition, granting unattended
    /// execution, or enabling/disabling OS wakeup. The target travels with the
    /// overlay so a moved list cannot redirect the answer.
    ConfirmSchedule(Box<crate::schedules::ScheduleConfirm>),
    /// Review the tool calls a crashed runtime left without an outcome, then
    /// acknowledge that their result is unknown. Acknowledging never replays
    /// them; it only releases the recovery gate the runtime holds.
    ConfirmRecovery(Box<SelectionModel>),
    /// `/thinking` — the session's Thinking Level, listing only the levels this
    /// model can actually distinguish.
    ThinkingPicker(Box<SelectionModel>),
    /// `/review` with no argument — which object to review. Options that need
    /// a target (`commit`, `branch`, `paths`) prefill the composer instead of
    /// launching with an empty target.
    ReviewScopePicker(Box<SelectionModel>),
    /// The explicit exit confirmation. Its rows are the runtime's affected
    /// executions, and its default cursor is the safe "stay" choice.
    ConfirmExit(Box<ExitConfirmOverlay>),
    /// A credential was detected in the composer; the person decides whether
    /// to capture it, send it as plain text, or keep editing.
    SecretReview(Box<SecretReviewOverlay>),
    /// `/secret` — paste a credential of any shape into a masked field.
    SecurePaste(Box<SecurePasteOverlay>),
}

/// A short label for the status line while an overlay is open.
impl Overlay {
    /// Status-strip copy, or `None` when the overlay speaks for itself.
    ///
    /// Only overlays that interrupt say anything here — they explain why the
    /// task stopped. A picker the user just opened already carries its title
    /// as its first row, and repeating it in the status strip prints the same
    /// sentence twice, one line apart.
    pub fn status_hint(&self, t: &crate::i18n::UiText) -> Option<&'static str> {
        match self {
            Overlay::Approval(_) => Some(t.overlay_approval),
            Overlay::Clarification(_) => Some(t.overlay_clarify),
            Overlay::DefinitionTrust(_) => Some(t.trust.overlay_title),
            Overlay::UnsupportedMedia(_) => Some(t.overlay_media),
            Overlay::ModelPicker(_)
            | Overlay::DefaultModelPicker(_)
            | Overlay::ModePicker(_)
            | Overlay::ThemePicker(_)
            | Overlay::CollabPicker(_)
            | Overlay::CheckpointPicker(_)
            | Overlay::ConfirmCheckpointRestore(_)
            | Overlay::ConfirmSessionDelete(_)
            | Overlay::ConfirmSchedule(_)
            | Overlay::ConfirmRecovery(_)
            | Overlay::ThinkingPicker(_)
            | Overlay::ReviewScopePicker(_)
            | Overlay::SecretReview(_)
            | Overlay::SecurePaste(_)
            | Overlay::ConfirmExit(_) => None,
        }
    }

    /// Hand pasted or burst text to this overlay when it owns a text field, and
    /// answer whether it took it.
    ///
    /// A question and a searchable picker are both places the user types; a
    /// list that filters nothing is not, and text aimed at it must not be
    /// swallowed. `false` means "not mine": the caller falls back to the
    /// composer, which is where a paste that belongs to no field has always
    /// gone.
    pub(crate) fn insert_text(&mut self, text: &str) -> bool {
        match self {
            Overlay::Clarification(ov) => {
                ov.insert_text(text);
                true
            }
            Overlay::SecurePaste(ov) => {
                ov.insert_text(text);
                true
            }
            Overlay::SecretReview(_) => false,
            Overlay::ModelPicker(m)
            | Overlay::DefaultModelPicker(m)
            | Overlay::ModePicker(m)
            | Overlay::ThemePicker(m)
            | Overlay::CollabPicker(m)
            | Overlay::UnsupportedMedia(m)
            | Overlay::CheckpointPicker(m)
            | Overlay::ConfirmCheckpointRestore(m)
            | Overlay::ConfirmSessionDelete(m)
            | Overlay::ConfirmRecovery(m)
            | Overlay::ReviewScopePicker(m) => {
                if !m.is_searchable() {
                    return false;
                }
                m.insert_query_text(text);
                true
            }
            Overlay::Approval(_)
            | Overlay::DefinitionTrust(_)
            | Overlay::ThinkingPicker(_)
            | Overlay::ConfirmSchedule(_)
            | Overlay::ConfirmExit(_) => false,
        }
    }
}

/// Everything a renderer needs to draw an overlay: its title, its fully
/// wrapped content, the text cursor, and the rows that must stay visible.
///
/// A `Line` index here is a post-wrap screen row; the scroll contract is
/// expressed in those rows so wrapping a long command cannot hide the focused
/// decision behind the fold.
pub struct OverlayContent {
    pub title: String,
    pub lines: Vec<Line<'static>>,
    pub cursor: Option<(usize, usize)>,
    /// Row of the focused item. A viewport must never scroll it away.
    pub cursor_row: Option<usize>,
    /// A row range (inclusive) that should stay together when it fits — the
    /// block of decisions the focused row belongs to.
    pub focus_block: Option<(usize, usize)>,
    /// Trailing rows of pinned chrome (the key hint). They stay at the bottom
    /// while the rows above them scroll.
    pub tail_pin: usize,
}

/// Content markers as produced by a builder, in pre-wrap row coordinates.
/// [`content`] remaps them once every row has been wrapped.
struct RawContent {
    title: String,
    lines: Vec<Line<'static>>,
    cursor: Option<(usize, usize)>,
    /// Pre-wrap row of the focused option / input.
    cursor_row: Option<usize>,
    /// Pre-wrap row range of the decision block.
    focus_block: Option<(usize, usize)>,
    /// Pre-wrap row where the pinned trailing chrome begins.
    tail_from: Option<usize>,
}

/// The overlay's title, content lines, and — when it has a text input — the
/// cursor position as `(row, display_col)` within those content lines.
pub fn content_lines(
    overlay: &Overlay,
    theme: &Theme,
    inner_width: usize,
    locale: crate::i18n::Locale,
) -> (String, Vec<Line<'static>>, Option<(usize, usize)>) {
    let content = content(overlay, theme, inner_width, locale);
    (content.title, content.lines, content.cursor)
}

/// Build the overlay content and resolve its viewport markers against the
/// wrapped rows.
pub fn content(
    overlay: &Overlay,
    theme: &Theme,
    inner_width: usize,
    locale: crate::i18n::Locale,
) -> OverlayContent {
    let raw = build_content(overlay, theme, inner_width, locale);
    let (lines, cursor, spans) = wrap_to_width(raw.lines, raw.cursor, inner_width);
    let total = lines.len();
    let map_row = |input: usize| spans.get(input).map(|(start, _)| *start);
    let map_range = |lo: usize, hi: usize| {
        let start = spans.get(lo)?.0;
        let (end_start, end_count) = *spans.get(hi)?;
        Some((start, end_start + end_count.saturating_sub(1)))
    };
    OverlayContent {
        title: raw.title,
        cursor,
        cursor_row: raw.cursor_row.and_then(map_row),
        focus_block: raw.focus_block.and_then(|(lo, hi)| map_range(lo, hi)),
        tail_pin: raw
            .tail_from
            .and_then(|from| map_row(from).map(|start| total.saturating_sub(start)))
            .unwrap_or(0),
        lines,
    }
}

/// Re-flow `lines` so none is wider than `width`, keeping each span's style.
///
/// Overlays carry things the user must read in full — a command they are about
/// to approve, the key that confirms it. Clipping those to the border turns a
/// decision prompt into a guess. Breaking is by display width rather than at
/// word boundaries so a long command wraps exactly where the box ends.
fn wrap_to_width(
    lines: Vec<Line<'static>>,
    cursor: Option<(usize, usize)>,
    width: usize,
) -> (
    Vec<Line<'static>>,
    Option<(usize, usize)>,
    Vec<(usize, usize)>,
) {
    if width == 0 {
        let spans = (0..lines.len()).map(|row| (row, 1)).collect();
        return (lines, cursor, spans);
    }
    let mut out: Vec<Line<'static>> = Vec::with_capacity(lines.len());
    // For each input row, the `(start, count)` span of output rows it produced.
    // Viewport markers are given in input rows and remapped through this.
    let mut spans: Vec<(usize, usize)> = Vec::with_capacity(lines.len());
    let mut cursor_out = cursor;
    for (idx, line) in lines.into_iter().enumerate() {
        let start = out.len();
        // Continuation rows inherit the row's own indent, so a wrapped
        // description stays under the option it belongs to instead of falling
        // back to column 0 where it reads as a new entry.
        let indent: String = line
            .spans
            .first()
            .map(|s| s.content.chars().take_while(|c| *c == ' ').collect())
            .unwrap_or_default();
        let indent = if indent.len() + 8 < width {
            indent
        } else {
            String::new()
        };
        // Flatten to styled characters so a break can be chosen by looking at
        // the whole row rather than one span at a time.
        let cells: Vec<(char, Style)> = line
            .spans
            .iter()
            .flat_map(|s| s.content.chars().map(move |c| (c, s.style)))
            .collect();

        let mut row_start = 0usize;
        while row_start < cells.len() {
            let mut used = if row_start > 0 { indent.len() } else { 0 };
            let mut end = row_start;
            let mut last_space: Option<usize> = None;
            while end < cells.len() {
                let w = unicode_width::UnicodeWidthChar::width(cells[end].0).unwrap_or(0);
                if used + w > width {
                    break;
                }
                used += w;
                end += 1;
                if cells[end - 1].0 == ' ' {
                    last_space = Some(end);
                }
            }
            // Prefer breaking after a space: splitting "Enter" into "En"/"ter"
            // is technically lossless and practically unreadable. A token
            // longer than the box still breaks hard — losing it is worse.
            if end < cells.len()
                && cells[end].0 != ' '
                && let Some(sp) = last_space
                && sp > row_start
            {
                end = sp;
            }
            let mut row_line = spans_of(&cells[row_start..end]);
            if row_start > 0 && !indent.is_empty() {
                row_line.spans.insert(0, Span::raw(indent.clone()));
            }
            out.push(row_line);
            row_start = end.max(row_start + 1);
            // Leading spaces from a word break would indent the next row.
            while row_start < cells.len() && cells[row_start].0 == ' ' && used >= width {
                row_start += 1;
            }
        }
        if out.len() == start {
            out.push(Line::from(""));
        }
        // The cursor is addressed by source row; move it onto the wrapped row
        // that now holds it.
        if let Some((crow, ccol)) = cursor
            && crow == idx
        {
            cursor_out = Some((start + ccol / width, ccol % width));
        }
        spans.push((start, out.len() - start));
    }
    (out, cursor_out, spans)
}

/// Rebuild spans from styled characters, merging runs that share a style.
fn spans_of(cells: &[(char, Style)]) -> Line<'static> {
    let mut spans: Vec<Span<'static>> = Vec::new();
    for (ch, style) in cells {
        match spans.last_mut() {
            Some(last) if last.style == *style => last.content.to_mut().push(*ch),
            _ => spans.push(Span::styled(ch.to_string(), *style)),
        }
    }
    Line::from(spans)
}

fn build_content(
    overlay: &Overlay,
    theme: &Theme,
    width: usize,
    locale: crate::i18n::Locale,
) -> RawContent {
    match overlay {
        Overlay::ModelPicker(model)
        | Overlay::DefaultModelPicker(model)
        | Overlay::ModePicker(model)
        | Overlay::ThemePicker(model)
        | Overlay::CollabPicker(model)
        | Overlay::UnsupportedMedia(model)
        | Overlay::CheckpointPicker(model)
        | Overlay::ConfirmCheckpointRestore(model)
        | Overlay::ConfirmSessionDelete(model)
        | Overlay::ConfirmRecovery(model)
        | Overlay::ThinkingPicker(model)
        | Overlay::ReviewScopePicker(model) => selection_content(model, theme, width, locale),
        Overlay::Approval(ov) => approval_content(ov, theme, width, locale),
        Overlay::DefinitionTrust(ov) => definition_trust_content(ov, theme, width, locale),
        Overlay::Clarification(ov) => clarification_content(ov, theme, width, locale),
        Overlay::ConfirmSchedule(ov) => selection_content(&ov.model, theme, width, locale),
        Overlay::ConfirmExit(ov) => exit_content(ov, theme, width, locale),
        Overlay::SecretReview(ov) => secret::review_content(ov, theme, width, locale),
        Overlay::SecurePaste(ov) => secret::paste_content(ov, theme, width, locale),
    }
}

/// How many rows the overlay needs, including its top rule.
///
/// The workbench reserves this instead of drawing the overlay on top: a
/// decision belongs where the input box was, and painting over the transcript
/// hides the very message the user is judging.
pub fn overlay_height(
    overlay: &Overlay,
    theme: &Theme,
    width: u16,
    locale: crate::i18n::Locale,
) -> u16 {
    content(overlay, theme, width as usize, locale).lines.len() as u16
}

/// The window of an overlay that a scrollable box shows: `offset` is the first
/// body row drawn, `body` how many body rows fit, and `region` where the pinned
/// trailing chrome begins.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct OverlayWindow {
    offset: usize,
    body: usize,
    region: usize,
}

/// Choose the scroll offset that keeps the focused row — and, when it fits, the
/// whole decision block around it — visible, with the trailing hint pinned to
/// the bottom.
///
/// This is recomputed from the content every frame rather than stored, so a
/// resize or a cursor move can never leave the focus off screen behind a stale
/// offset.
fn overlay_window(
    total: usize,
    height: usize,
    cursor_row: Option<usize>,
    focus_block: Option<(usize, usize)>,
    tail_pin: usize,
) -> OverlayWindow {
    if total == 0 || height == 0 || total <= height {
        return OverlayWindow {
            offset: 0,
            body: total,
            region: total,
        };
    }
    // Never let the pinned tail consume the whole box: the focused row needs at
    // least one body row of its own.
    let tail = tail_pin.min(total).min(height - 1);
    let region = total - tail;
    let body = height - tail;
    let max_offset = region.saturating_sub(body);
    // Prefer the whole decision block; fall back to the focused row alone when
    // the block is taller than the viewport.
    let block = focus_block.filter(|(lo, hi)| hi >= lo && *hi < region && (hi - lo + 1) <= body);
    let anchor_end = match block {
        Some((_, hi)) => hi,
        None => cursor_row.filter(|row| *row < region).unwrap_or(region - 1),
    };
    let anchor_start = match block {
        Some((lo, _)) => lo,
        None => anchor_end,
    };
    let mut offset = (anchor_end + 1).saturating_sub(body);
    if offset > anchor_start {
        offset = anchor_start;
    }
    // Whatever anchor the block picked, the cursor row itself must be visible.
    if let Some(row) = cursor_row.filter(|row| *row < region) {
        if row < offset {
            offset = row;
        } else if row >= offset + body {
            offset = row + 1 - body;
        }
    }
    OverlayWindow {
        offset: offset.min(max_offset),
        body,
        region,
    }
}

fn visible_lines(
    lines: &[Line<'static>],
    total: usize,
    height: usize,
    window: OverlayWindow,
) -> Vec<Line<'static>> {
    if total <= height {
        return lines.to_vec();
    }
    let mut out: Vec<Line<'static>> = lines[window.offset..window.offset + window.body].to_vec();
    out.extend_from_slice(&lines[window.region..]);
    out
}

/// Map the content cursor into the drawn rows, or `None` when the viewport
/// scrolled it away (it can only be away for a search field whose list scrolled
/// below it).
fn cursor_in_window(
    cursor: Option<(usize, usize)>,
    total: usize,
    height: usize,
    window: OverlayWindow,
) -> Option<(usize, usize)> {
    let (row, col) = cursor?;
    if total <= height {
        return Some((row, col));
    }
    if row < window.region {
        if row < window.offset || row >= window.offset + window.body {
            return None;
        }
        Some((row - window.offset, col))
    } else {
        Some((window.body + (row - window.region), col))
    }
}

fn selection_overlay(overlay: &Overlay) -> bool {
    matches!(
        overlay,
        Overlay::ModelPicker(_)
            | Overlay::DefaultModelPicker(_)
            | Overlay::ModePicker(_)
            | Overlay::ThemePicker(_)
            | Overlay::CollabPicker(_)
            | Overlay::UnsupportedMedia(_)
            | Overlay::CheckpointPicker(_)
            | Overlay::ConfirmCheckpointRestore(_)
            | Overlay::ConfirmSessionDelete(_)
            | Overlay::ConfirmSchedule(_)
            | Overlay::ConfirmRecovery(_)
            | Overlay::ThinkingPicker(_)
            | Overlay::ReviewScopePicker(_)
            | Overlay::ConfirmExit(_)
    )
}

fn line_plain(line: &Line<'static>) -> String {
    line.spans
        .iter()
        .map(|span| span.content.as_ref())
        .collect()
}

/// Remove `chars` characters from the front of a styled line, keeping every
/// remaining span's style. The frame names the decision, so a body row that
/// repeated that name would print the same heading twice on a secondary page.
fn strip_line_prefix(line: &mut Line<'static>, chars: usize) {
    let mut left = chars;
    let mut spans: Vec<Span<'static>> = Vec::with_capacity(line.spans.len());
    for span in line.spans.drain(..) {
        if left == 0 {
            spans.push(span);
            continue;
        }
        let count = span.content.chars().count();
        if count <= left {
            left -= count;
            continue;
        }
        let rest: String = span.content.chars().skip(left).collect();
        left = 0;
        spans.push(Span::styled(rest, span.style));
    }
    line.spans = spans;
}

fn is_rule_line(line: &Line<'static>) -> bool {
    let plain: String = line
        .spans
        .iter()
        .map(|span| span.content.as_ref())
        .collect();
    let plain = plain.trim();
    !plain.is_empty() && plain.chars().all(|ch| ch == '\u{2500}')
}

/// Project the inline content into the framed secondary-page form.
///
/// The inline form owns a boundary rule and, for a picker, its title; the frame
/// draws both. Removing only those two rows leaves the decision itself byte for
/// byte the same, including the focused option and its pinned key hint.
fn modal_content(
    overlay: &Overlay,
    theme: &Theme,
    inner_width: usize,
    locale: crate::i18n::Locale,
) -> OverlayContent {
    let mut content = content(overlay, theme, inner_width, locale);
    let mut drop = usize::from(content.lines.first().is_some_and(is_rule_line));
    if selection_overlay(overlay)
        && content.lines.get(drop).is_some_and(|line| {
            let plain: String = line
                .spans
                .iter()
                .map(|span| span.content.as_ref())
                .collect();
            plain.trim() == content.title.trim()
        })
    {
        drop += 1;
    }
    if drop == 0 {
        return content;
    }
    content.lines.drain(..drop);
    content.cursor = content
        .cursor
        .map(|(row, col)| (row.saturating_sub(drop), col));
    content.cursor_row = content.cursor_row.map(|row| row.saturating_sub(drop));
    content.focus_block = content
        .focus_block
        .map(|(lo, hi)| (lo.saturating_sub(drop), hi.saturating_sub(drop)));
    if matches!(overlay, Overlay::Clarification(_)) {
        // The prompt row opens with its own `◇ 需要澄清` label. The frame now
        // carries that identity, so strip only the label and keep the live
        // question itself untouched.
        let marker = format!("◇ {}", content.title);
        if let Some(line) = content
            .lines
            .iter_mut()
            .find(|line| line_plain(line).starts_with(&marker))
        {
            strip_line_prefix(line, marker.chars().count());
            while line
                .spans
                .first()
                .is_some_and(|span| span.content.starts_with(' '))
            {
                strip_line_prefix(line, 1);
            }
        }
    }
    content
}

/// Draw an overlay opened from a secondary page as an opaque framed modal.
///
/// The conversation's inline decision card is intentionally a different host:
/// it stays in the composer slot and keeps its existing chrome. This frame is
/// only used when the overlay sits over an independent page, so the page
/// behind it cannot be scrolled or selected through the decision.
pub fn render_modal_overlay(
    frame: &mut Frame,
    area: Rect,
    overlay: &Overlay,
    theme: &Theme,
    locale: crate::i18n::Locale,
) {
    if area.width < 4 || area.height == 0 {
        return;
    }
    // Below three rows the page has no room for a border. Do not leave a
    // keyboard-owning overlay invisible: keep its identity and focused row in
    // the host's own rows instead.
    if area.height < 3 {
        let compact_width = area.width.saturating_sub(2).max(1);
        let content = modal_content(overlay, theme, compact_width as usize, locale);
        let title = truncate_display(&content.title, area.width as usize);
        let first = content
            .lines
            .iter()
            .find(|line| !line_plain(line).trim().is_empty());
        frame.render_widget(ratatui::widgets::Clear, area);
        let mut lines: Vec<Line<'static>> = Vec::with_capacity(2);
        if area.height == 1 {
            let first_plain = first.map(line_plain).unwrap_or_default();
            lines.push(Line::from(Span::styled(
                truncate_display(&format!("{title} · {first_plain}"), area.width as usize),
                Style::default()
                    .fg(theme.accent.primary)
                    .add_modifier(Modifier::BOLD),
            )));
        } else {
            lines.push(Line::from(Span::styled(
                title,
                Style::default()
                    .fg(theme.accent.primary)
                    .add_modifier(Modifier::BOLD),
            )));
            if let Some(line) = first {
                lines.push(line.clone());
            }
        }
        frame.render_widget(Paragraph::new(lines), area);
        return;
    }
    let width = area
        .width
        .saturating_sub(4)
        .min(100)
        .max(area.width.min(20));
    let inner_width = width.saturating_sub(2).max(1);
    let content = modal_content(overlay, theme, inner_width as usize, locale);
    let max_height = area.height.saturating_sub(2).max(3);
    let height = (content.lines.len() as u16)
        .saturating_add(2)
        .min(max_height)
        .max(3);
    let popup = Rect {
        x: area.x + area.width.saturating_sub(width) / 2,
        y: area.y + area.height.saturating_sub(height) / 2,
        width,
        height,
    };
    frame.render_widget(ratatui::widgets::Clear, popup);
    let block = ratatui::widgets::Block::default()
        .borders(ratatui::widgets::Borders::ALL)
        .border_style(Style::default().fg(theme.border.normal))
        .style(Style::default().bg(theme.surface.elevated));
    let title = truncate_display(&content.title, width.saturating_sub(4) as usize);
    let block = block.title(Span::styled(
        format!(" {title} "),
        Style::default()
            .fg(theme.accent.primary)
            .add_modifier(Modifier::BOLD),
    ));
    frame.render_widget(block, popup);
    let inner = Rect {
        x: popup.x + 1,
        y: popup.y + 1,
        width: popup.width.saturating_sub(2),
        height: popup.height.saturating_sub(2),
    };
    if inner.width == 0 || inner.height == 0 {
        return;
    }
    let total = content.lines.len();
    let window = overlay_window(
        total,
        inner.height as usize,
        content.cursor_row,
        content.focus_block,
        content.tail_pin,
    );
    let lines = visible_lines(&content.lines, total, inner.height as usize, window);
    frame.render_widget(Paragraph::new(lines), inner);
    if let Some((row, col)) = cursor_in_window(content.cursor, total, inner.height as usize, window)
    {
        let x = inner.x.saturating_add(col as u16);
        let y = inner.y.saturating_add(row as u16);
        if x < inner.x.saturating_add(inner.width) {
            frame.set_cursor_position(ratatui::layout::Position::new(x, y));
        }
    }
}

/// Draw the active overlay centered over `area` (modal form, used on
/// non-conversation screens).
pub fn render_overlay(
    frame: &mut Frame,
    area: Rect,
    overlay: &Overlay,
    theme: &Theme,
    locale: crate::i18n::Locale,
) {
    // No frame, for any of them. These surfaces sit in the composer's slot with
    // the conversation directly above; a box around them adds a border to
    // parse and a column of padding to nothing, and having some framed and
    // some bare made the same keys feel like different modes.
    let content = content(overlay, theme, area.width as usize, locale);
    let total = content.lines.len();
    let h = (total as u16).min(area.height);
    let [row] = Layout::vertical([Constraint::Length(h)])
        .flex(Flex::End)
        .areas(area);
    let height = row.height as usize;
    let window = overlay_window(
        total,
        height,
        content.cursor_row,
        content.focus_block,
        content.tail_pin,
    );
    let lines = visible_lines(&content.lines, total, height, window);
    // The decision reads as part of the conversation, so it sits on the
    // conversation's own background: no raised panel, no slab of a different
    // colour behind the block. Painting the canvas is also what keeps the text
    // of a full-screen page from showing through under the last line.
    theme.paint_surface(frame, row, theme.surface.canvas);
    frame.render_widget(Paragraph::new(lines), row);
    // A text field in an overlay needs a visible insertion point. The
    // composer's cursor is suppressed while an overlay owns the slot, so if
    // this does not place it, a question the user must type into has none.
    if let Some((crow, ccol)) = cursor_in_window(content.cursor, total, height, window) {
        let x = row.x.saturating_add(ccol as u16);
        let y = row.y.saturating_add(crow as u16);
        if x < row.x.saturating_add(row.width) {
            frame.set_cursor_position(ratatui::layout::Position::new(x, y));
        }
    }
}

/// Gap between two tabs in the strip.
const TAB_SEP: usize = 3;
/// `… ` / ` …` — the marker that says tabs are clipped on that side.
const TAB_ELLIPSIS: usize = 2;

/// One tab, measured once so the strip can be laid out without re-measuring.
struct TabCell {
    marker: &'static str,
    label: String,
    style: Style,
    width: usize,
    active: bool,
}

fn clarification_tabs(
    ov: &ClarificationOverlay,
    theme: &Theme,
    max_label: usize,
    t: &crate::i18n::UiText,
) -> Vec<TabCell> {
    ov.questions()
        .iter()
        .enumerate()
        .map(|(i, q)| {
            let current = i == ov.active();
            // The three states are exclusive: the tab you are on says where
            // you are, and the headline's count already says how far along the
            // interaction is.
            let marker = if current {
                t.clarify_tab_current
            } else if q.answer.is_some() {
                t.clarify_tab_answered
            } else {
                t.clarify_tab_pending
            };
            let label = truncate_display(&q.display_header(), max_label);
            let style = if current {
                Style::default()
                    .fg(theme.accent.primary)
                    .add_modifier(Modifier::BOLD)
            } else if q.answer.is_some() {
                Style::default().fg(theme.status.success)
            } else {
                Style::default().fg(theme.text.muted)
            };
            let width = 2 + UnicodeWidthStr::width(label.as_str());
            TabCell {
                marker,
                label,
                style,
                width,
                active: current,
            }
        })
        .collect()
}

/// The widest window of tabs containing `active` that fits `budget` columns,
/// including the `…` markers for what it clips on each side.
///
/// Keeping the ACTIVE tab visible is the whole contract: an 8-question
/// interaction on an 80-column terminal must never scroll the tab you are on
/// off the strip.
fn tab_window(cells: &[TabCell], active: usize, budget: usize) -> (usize, usize) {
    let n = cells.len();
    if n == 0 {
        return (0, 0);
    }
    let cost = |s: usize, e: usize| -> usize {
        let body: usize = (s..=e).map(|i| cells[i].width).sum::<usize>() + TAB_SEP * (e - s);
        let left = if s > 0 { TAB_ELLIPSIS + TAB_SEP } else { 0 };
        let right = if e + 1 < n { TAB_SEP + TAB_ELLIPSIS } else { 0 };
        body + left + right
    };
    if cost(0, n - 1) <= budget {
        return (0, n - 1);
    }
    let (mut s, mut e) = (active, active);
    let mut prefer_left = active > 0;
    loop {
        let mut grew = false;
        for left in [prefer_left, !prefer_left] {
            if left && s > 0 && cost(s - 1, e) <= budget {
                s -= 1;
                grew = true;
                break;
            }
            if !left && e + 1 < n && cost(s, e + 1) <= budget {
                e += 1;
                grew = true;
                break;
            }
        }
        if !grew {
            break;
        }
        prefer_left = !prefer_left;
    }
    (s, e)
}

/// The tab row and its underline row. Both fit `width` exactly, so the
/// underline stays under the tab it belongs to and `wrap_to_width` never has
/// to break either one.
fn clarification_tab_rows(
    ov: &ClarificationOverlay,
    theme: &Theme,
    width: usize,
    t: &crate::i18n::UiText,
) -> (Line<'static>, Line<'static>) {
    // Markers, separators and a possible ellipsis on each side come out of the
    // label budget before a single label is measured.
    let chrome = 2 + TAB_SEP * 2 + TAB_ELLIPSIS * 2 + 2;
    let max_label = width.saturating_sub(chrome).max(1);
    let cells = clarification_tabs(ov, theme, max_label, t);
    let (start, end) = tab_window(&cells, ov.active(), width);

    let mut spans: Vec<Span<'static>> = Vec::new();
    let mut used = 0usize;
    let mut active_col = 0usize;
    let mut active_width = 0usize;
    fn push(spans: &mut Vec<Span<'static>>, used: &mut usize, span: Span<'static>) {
        *used += UnicodeWidthStr::width(span.content.as_ref());
        spans.push(span);
    }
    if start > 0 {
        push(
            &mut spans,
            &mut used,
            Span::styled("… ".to_string(), Style::default().fg(theme.text.muted)),
        );
    }
    for (i, cell) in cells.iter().enumerate().take(end + 1).skip(start) {
        if i > start {
            push(&mut spans, &mut used, Span::raw(" ".repeat(TAB_SEP)));
        }
        if cell.active {
            active_col = used;
            active_width = cell.width;
        }
        push(&mut spans, &mut used, Span::styled(cell.marker, cell.style));
        push(
            &mut spans,
            &mut used,
            Span::styled(format!(" {}", cell.label), cell.style),
        );
    }
    if end + 1 < cells.len() {
        push(
            &mut spans,
            &mut used,
            Span::styled(" …".to_string(), Style::default().fg(theme.text.muted)),
        );
    }
    let underline = format!(
        "{}{}",
        " ".repeat(active_col.min(width)),
        "\u{2501}".repeat(active_width.min(width.saturating_sub(active_col)))
    );
    (
        Line::from(spans),
        Line::from(Span::styled(
            underline,
            Style::default().fg(theme.accent.primary),
        )),
    )
}

/// Digit column width of the largest 1-based index in an option list of
/// `total`. Every row reserves this many columns, so `9.` and `10.` keep their
/// labels in one vertical line.
fn option_number_width(total: usize) -> usize {
    total.max(1).to_string().len()
}

/// `" 1."` / `"10."` — the right-aligned, stable number half of an option
/// row. Callers add their own separator and label.
fn option_number(index: usize, total: usize) -> String {
    format!("{:>width$}.", index + 1, width = option_number_width(total))
}

/// The width-stable text columns every numbered option row opens with: focus
/// marker, number, and (for a multi-choice) the selection box.
///
/// The focus column is always reserved, so moving the cursor never shifts the
/// label; the number column is padded from the option count, so 9 and 10 align;
/// the selection box keeps this project's existing `[x]` / `[ ]` vocabulary.
/// Styles are the row's own: the focus glyph wears the accent, the focused
/// number brightens with its label, and an unfocused number sits one step below
/// the label instead of competing with it.
fn option_prefix_spans(
    index: usize,
    total: usize,
    focused: bool,
    marker: &str,
    state: Option<&str>,
    theme: &Theme,
) -> Vec<Span<'static>> {
    let focus = if focused {
        marker.to_string()
    } else {
        " ".repeat(UnicodeWidthStr::width(marker))
    };
    let focus_style = if focused {
        Style::default().fg(theme.accent.primary)
    } else {
        Style::default()
    };
    let number_style = if focused {
        Style::default()
            .fg(theme.text.primary)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(theme.text.secondary)
    };
    let mut spans = vec![
        Span::styled(format!("{focus} "), focus_style),
        Span::styled(format!("{} ", option_number(index, total)), number_style),
    ];
    if let Some(state) = state {
        spans.push(Span::styled(
            format!("{state} "),
            Style::default().fg(theme.text.secondary),
        ));
    }
    spans
}

/// Push one list row, wrapping its label to the space left after `prefix` and
/// indenting the continuation under the label rather than under the margin.
fn push_wrapped_row(
    lines: &mut Vec<Line<'static>>,
    prefix: Vec<Span<'static>>,
    label: &str,
    label_style: Style,
    suffix: Option<Span<'static>>,
    width: usize,
) {
    let prefix_width: usize = prefix
        .iter()
        .map(|s| UnicodeWidthStr::width(s.content.as_ref()))
        .sum();
    let indent = " ".repeat(prefix_width);
    let suffix_width = suffix
        .as_ref()
        .map(|s| UnicodeWidthStr::width(s.content.as_ref()))
        .unwrap_or(0);
    let first_room = width.saturating_sub(prefix_width + suffix_width).max(1);
    let cont_room = width.saturating_sub(prefix_width + suffix_width).max(1);
    let mut chunks: Vec<String> = Vec::new();
    let mut rest = label;
    while !rest.is_empty() {
        let room = if chunks.is_empty() {
            first_room
        } else {
            cont_room
        };
        let (piece, tail) = crate::render::text::take_display_prefix(rest, room);
        // Prefer breaking after a space: splitting a word is lossless and
        // unreadable. A token longer than the row still breaks hard.
        if !tail.is_empty()
            && !tail.starts_with(' ')
            && let Some(cut) = piece.rfind(' ')
            && cut > 0
        {
            let kept = piece[..cut].to_string();
            chunks.push(kept);
            rest = rest[cut..].trim_start();
            continue;
        }
        chunks.push(piece);
        rest = tail;
    }
    if chunks.is_empty() {
        chunks.push(String::new());
    }
    let last = chunks.len() - 1;
    for (i, chunk) in chunks.into_iter().enumerate() {
        let mut spans = if i == 0 {
            prefix.clone()
        } else {
            vec![Span::raw(indent.clone())]
        };
        spans.push(Span::styled(chunk, label_style));
        if i == last
            && let Some(suffix) = suffix.clone()
        {
            spans.push(suffix);
        }
        lines.push(Line::from(spans));
    }
}

/// How many rows of an answer the interaction shows at once.
///
/// The editor behind the field is the composer's, so the wrapping and the caret
/// rule are the composer's too; how much of it is on screen is this surface's
/// own choice — a clarification is one answer, not a whole message draft.
const FIELD_MAX_ROWS: usize = 4;

fn clarification_content(
    ov: &ClarificationOverlay,
    theme: &Theme,
    width: usize,
    locale: crate::i18n::Locale,
) -> RawContent {
    let t = locale.text();
    let mut lines: Vec<Line> = Vec::new();
    // The rule is the boundary between the conversation and the decision, so
    // the block starts on the same line every other interaction starts on.
    lines.push(decision_rule(theme, width));
    // A strip of one tab is chrome, not information: the legacy single-question
    // shape renders exactly as it always did.
    if !ov.legacy() {
        let (tabs, underline) = clarification_tab_rows(ov, theme, width, t);
        lines.push(tabs);
        lines.push(underline);
    }

    let questions = ov.questions();
    let Some(active) = questions.get(ov.active()) else {
        lines.push(help_line(theme, t.clarify_hint));
        return RawContent {
            title: t.clarify_title.to_string(),
            lines,
            cursor: None,
            cursor_row: None,
            focus_block: None,
            tail_from: None,
        };
    };

    // One row carries the block's identity and the question it is asking. The
    // live question is stated HERE and nowhere else: while this card owns it,
    // the running call's row and the status strip stand down, so the text a
    // user reads above the options is the one they are answering.
    let mut prompt = vec![
        Span::styled(
            format!("◇ {}  ", t.clarify_title),
            Style::default()
                .fg(theme.accent.primary)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            active.prompt.clone(),
            Style::default()
                .fg(theme.text.primary)
                .add_modifier(Modifier::BOLD),
        ),
    ];
    let mut badges: Vec<String> = Vec::new();
    if !ov.attachments().is_empty() {
        badges.push(
            t.clarify_images_badge
                .replace("{}", &ov.attachments().len().to_string()),
        );
    }
    if active.is_multi() {
        badges.push(t.clarify_multi_badge.to_string());
        if active.min_choices > 0 {
            badges.push(
                t.clarify_min_choices
                    .replace("{}", &active.min_choices.to_string()),
            );
        }
        if let Some(max) = active.max_choices {
            badges.push(t.clarify_max_choices.replace("{}", &max.to_string()));
        }
    }
    if !badges.is_empty() {
        prompt.push(Span::styled(
            format!("  · {}", badges.join(" · ")),
            Style::default().fg(theme.text.secondary),
        ));
    }
    lines.push(Line::from(prompt));
    lines.push(Line::from(""));

    let mut cursor_at: Option<(usize, usize)> = None;
    // Every option row (including its wrapped continuation rows), so the
    // decision block can be kept together when it fits.
    let mut option_rows: Vec<(usize, usize)> = Vec::new();
    let mut cursor_row: Option<usize> = None;
    if active.kind == ClarificationQuestionKind::Text {
        // The field owns its own plane. "Where do I type" has to be answered
        // before the words are read, so the rows take the input surface and
        // their edges are the ordinary border — a region, the same weight as
        // every other boundary in this TUI. The focus cue is inside: `>` and the
        // caret in the accent. Two bright rules would read as a selected button
        // and out-shout the question they belong to.
        let separator = Style::default().fg(theme.border.normal);
        let edge = "─".repeat(width.max(1));
        lines.push(Line::from(Span::styled(edge.clone(), separator)));
        let (field, caret) = active.field_cursor();
        let prompt = "> ";
        let cont = "  ";
        // The editor's own wrapping and caret mapping, so a wrapped answer and
        // a wrapped draft place the insertion point identically.
        let (rows, caret_row) = wrap_with_caret(
            field,
            caret,
            width,
            UnicodeWidthStr::width(prompt),
            UnicodeWidthStr::width(cont),
        );
        let (scroll, shown) = row_window(rows.len(), caret_row, FIELD_MAX_ROWS);
        let field_style = Style::default()
            .fg(theme.text.primary)
            .bg(theme.surface.input);
        for (offset, row) in rows.into_iter().skip(scroll).take(shown).enumerate() {
            let prefix = if scroll + offset == 0 { prompt } else { cont };
            let mut spans = vec![Span::styled(
                prefix,
                Style::default()
                    .fg(theme.accent.primary)
                    .bg(theme.surface.input),
            )];
            let used = UnicodeWidthStr::width(prefix) + UnicodeWidthStr::width(row.text.as_str());
            spans.push(Span::styled(row.text, field_style));
            if used < width {
                // Paint the rest of the row: a surface has to read as a field,
                // not as a highlight behind three words.
                spans.push(Span::styled(" ".repeat(width - used), field_style));
            }
            let line = lines.len();
            lines.push(Line::from(spans));
            if let Some(col) = row.caret_col
                && !active.on_chat_row()
            {
                cursor_at = Some((line, col));
                cursor_row = Some(line);
            }
        }
        lines.push(Line::from(Span::styled(edge, separator)));
    } else {
        let recorded = match active.answer.as_ref() {
            Some(crate::overlay::clarification::Answer::Picks(picks)) => picks.first().copied(),
            _ => None,
        };
        let total = active.rows();
        for (i, option) in active.options.iter().enumerate() {
            let focused = i == active.cursor;
            let state = active
                .is_multi()
                .then(|| if active.selected[i] { "[x]" } else { "[ ]" });
            let prefix = option_prefix_spans(
                i,
                total,
                focused,
                crate::presentation::tokens::FOCUS_CURSOR,
                state,
                theme,
            );
            let label_style = if focused {
                Style::default()
                    .fg(theme.text.primary)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(theme.text.primary)
            };
            // A recorded single pick is marked so reopening a settled question
            // shows what was chosen; the cursor only says where the arrows are.
            let suffix = (recorded == Some(i))
                .then(|| Span::styled(" ✓", Style::default().fg(theme.status.success)));
            let start = lines.len();
            push_wrapped_row(&mut lines, prefix, option, label_style, suffix, width);
            option_rows.push((start, lines.len() - 1));
            if focused {
                cursor_row = Some(start);
            }
        }
        if active.allow_other {
            let focused = active.on_other_row();
            let prefix = option_prefix_spans(
                active.options.len(),
                total,
                focused,
                crate::presentation::tokens::FOCUS_CURSOR,
                None,
                theme,
            );
            let prefix_w: usize = prefix
                .iter()
                .map(|s| UnicodeWidthStr::width(s.content.as_ref()))
                .sum();
            let row = lines.len();
            let mut spans = prefix;
            let (field, caret) = active.field_cursor();
            let avail = width.saturating_sub(prefix_w).max(1);
            let (rows, caret_row) = wrap_with_caret(field, caret, avail, 0, 0);
            let shown = rows.get(caret_row);
            let caret_col = shown.and_then(|row| row.caret_col);
            if field.is_empty() {
                spans.push(Span::styled(
                    crate::render::text::truncate_display(t.clarify_other, avail),
                    Style::default().fg(theme.text.muted),
                ));
            } else if let Some(shown) = shown {
                spans.push(Span::styled(
                    shown.text.clone(),
                    Style::default().fg(theme.text.primary),
                ));
            }
            if focused {
                cursor_at = Some((row, prefix_w + caret_col.unwrap_or(0)));
                cursor_row = Some(row);
            }
            lines.push(Line::from(spans));
            option_rows.push((row, row));
        }
    }

    if active.kind != ClarificationQuestionKind::Text {
        lines.push(Line::from(Span::styled(
            "─".repeat(width.max(1)),
            Style::default().fg(theme.border.normal),
        )));
    }
    let focused = active.on_chat_row();
    let prefix = if active.kind == ClarificationQuestionKind::Text {
        vec![if focused {
            Span::styled(
                format!("{} ", crate::presentation::tokens::FOCUS_CURSOR),
                Style::default().fg(theme.accent.primary),
            )
        } else {
            Span::raw("  ")
        }]
    } else {
        option_prefix_spans(
            active.rows() - 1,
            active.rows(),
            focused,
            crate::presentation::tokens::FOCUS_CURSOR,
            active.is_multi().then_some("   "),
            theme,
        )
    };
    let mut label_style = Style::default().fg(theme.text.primary);
    if focused {
        label_style = label_style.add_modifier(Modifier::BOLD);
        cursor_row = Some(lines.len());
    }
    let start = lines.len();
    push_wrapped_row(
        &mut lines,
        prefix,
        t.clarify_direct_chat,
        label_style,
        None,
        width,
    );
    if active.kind != ClarificationQuestionKind::Text || focused {
        option_rows.push((start, lines.len() - 1));
    }

    // The hint (with any blocking notice) is chrome: it stays pinned while the
    // rows above it scroll, so the keys that resolve the question are never
    // scrolled off with the options.
    let tail_from = Some(lines.len());
    if let Some(notice) = ov.notice() {
        let text = match notice {
            crate::overlay::clarification::ClarificationNotice::MinChoices(n) => {
                t.clarify_min_choices_blocked.replace("{}", &n.to_string())
            }
            crate::overlay::clarification::ClarificationNotice::MaxChoices(n) => {
                t.clarify_max_choices_blocked.replace("{}", &n.to_string())
            }
        };
        lines.push(Line::from(Span::styled(
            text,
            Style::default().fg(theme.status.warning),
        )));
    }

    lines.push(Line::from(""));
    // With a single question, `Tab`/`Shift+Tab` have nothing to switch to, so
    // the hint must not advertise them. The keyboard contract is unchanged —
    // only the hint text is.
    let single = ov.len() <= 1;
    let hint = if active.on_chat_row() {
        t.clarify_direct_chat_hint
    } else if active.typing() {
        if single {
            t.clarify_nav_hint_text_single
        } else {
            t.clarify_nav_hint_text
        }
    } else if active.is_multi() {
        if single {
            t.clarify_nav_hint_multi_single
        } else {
            t.clarify_nav_hint_multi
        }
    } else if single {
        t.clarify_nav_hint_single
    } else {
        t.clarify_nav_hint
    };
    lines.push(help_line(theme, hint));
    RawContent {
        title: t.clarify_title.to_string(),
        lines,
        cursor: cursor_at,
        cursor_row,
        focus_block: option_rows
            .first()
            .zip(option_rows.last())
            .map(|(first, last)| (first.0, last.1)),
        tail_from,
    }
}

fn selection_content(
    model: &SelectionModel,
    theme: &Theme,
    width: usize,
    locale: crate::i18n::Locale,
) -> RawContent {
    selection_content_with_extra(model, theme, width, locale, Vec::new(), false)
}

/// A picker plus caller-owned rows between its summary and its options.
///
/// The exit dialog puts the affected executions there: they are the evidence
/// for the choice, so they belong above it, in the picker's own grammar.
fn selection_content_with_extra(
    model: &SelectionModel,
    theme: &Theme,
    width: usize,
    locale: crate::i18n::Locale,
    extra: Vec<Line<'static>>,
    compact: bool,
) -> RawContent {
    let t = locale.text();
    let mut lines: Vec<Line> = Vec::new();
    let mut cursor = None;
    let mut cursor_row: Option<usize> = None;
    let mut focus_block: Option<(usize, usize)> = None;
    // Every interaction starts on the same boundary rule. Without a frame the
    // title has nowhere else to sit, and a list of choices with no question
    // above it is a puzzle.
    lines.push(decision_rule(theme, width));
    lines.push(Line::from(Span::styled(
        model.title.clone(),
        Style::default()
            .fg(theme.accent.primary)
            .add_modifier(Modifier::BOLD),
    )));
    if let Some(desc) = &model.description {
        lines.push(Line::from(Span::styled(
            desc.clone(),
            Style::default().fg(theme.text.secondary),
        )));
        if !compact {
            lines.push(Line::from(""));
        }
    }
    lines.extend(extra);
    if model.is_searchable() {
        // The search box is this picker's editor, so it is drawn the way every
        // other editor in this TUI is drawn: on its own input surface, with the
        // caret at the column the caret is actually on. It used to be pinned a
        // fixed eight columns past the end of the text, which put it in the
        // wrong place for any query and off the card for a long one.
        let prefix = t.picker_search;
        let prefix_w = UnicodeWidthStr::width(prefix);
        let field = Style::default()
            .fg(theme.text.primary)
            .bg(theme.surface.input);
        let label = Style::default()
            .fg(theme.text.secondary)
            .bg(theme.surface.input);
        let avail = width.saturating_sub(prefix_w).max(1);
        let (text, caret) = model.query_field();
        // One query, one row: the window follows the caret, so a query longer
        // than the card stays usable instead of running off it.
        let (rows, caret_row) = wrap_with_caret(text, caret, avail, 0, 0);
        let shown = rows.get(caret_row);
        let row = lines.len();
        let typed = shown.map(|r| r.text.clone()).unwrap_or_default();
        let used = prefix_w + UnicodeWidthStr::width(typed.as_str());
        let mut spans = vec![Span::styled(prefix, label)];
        spans.push(Span::styled(typed, field));
        if used < width {
            // The lane runs to the edge of the card: a field is a place, not a
            // highlight behind the characters currently in it.
            spans.push(Span::styled(" ".repeat(width - used), field));
        }
        lines.push(Line::from(spans));
        if let Some(col) = shown.and_then(|r| r.caret_col) {
            cursor = Some((row, prefix_w + col));
            cursor_row = Some(row);
        }
        lines.push(Line::from(""));
    }

    let visible = model.visible_rows();
    let total = visible.len();
    for (pos, (_, opt, is_cursor)) in visible.into_iter().enumerate() {
        let row = lines.len();
        let focus = if is_cursor {
            crate::presentation::tokens::FOCUS_CURSOR
        } else {
            " "
        };
        // A searchable list types digits into the query, so it stays
        // unnumbered; every other picker numbers its rows from the count so a
        // two-digit row never shifts the label. A destructive confirmation
        // also stays unnumbered: it disables digit quick-select, so a painted
        // number would be a dead affordance.
        let number = if model.is_searchable() || !model.digits_select() {
            String::new()
        } else {
            format!("{} ", option_number(pos, total))
        };
        let base = if opt.is_enabled() {
            if is_cursor {
                Style::default()
                    .fg(theme.accent.primary)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default()
            }
        } else {
            Style::default().fg(theme.text.secondary)
        };
        let mut spans = vec![Span::styled(format!("{focus} {number}{}", opt.label), base)];
        if opt.recommended {
            spans.push(Span::styled(
                t.picker_recommended,
                Style::default().fg(theme.status.success),
            ));
        }
        if opt.current {
            spans.push(Span::styled(
                t.picker_current,
                Style::default().fg(theme.text.secondary),
            ));
        }
        lines.push(Line::from(spans));
        if let Some(desc) = &opt.description
            && !compact
        {
            lines.push(Line::from(Span::styled(
                format!("     {desc}"),
                Style::default().fg(theme.text.secondary),
            )));
        }
        if let Some(reason) = &opt.disabled_reason {
            lines.push(Line::from(Span::styled(
                format!("     × {reason}"),
                Style::default().fg(theme.text.secondary),
            )));
        }
        if is_cursor {
            cursor_row = Some(row);
            // The focused option and its supporting description/reason are one
            // decision; keep them together when the viewport is tall enough.
            focus_block = Some((row, lines.len() - 1));
        }
    }

    // The key hint is chrome: pinned to the bottom while the list scrolls.
    let tail_from = Some(lines.len());
    if !compact {
        lines.push(Line::from(""));
    }
    lines.push(help_line(theme, t.picker_hint));
    RawContent {
        title: model.title.clone(),
        lines,
        cursor,
        cursor_row,
        focus_block,
        tail_from,
    }
}

/// At most this many execution rows are listed. The summary keeps the true
/// count, and the overflow row says how many are not shown: a dialog that
/// silently clipped the list would understate what the exit affects.
const EXIT_TASK_ROWS: usize = 8;

/// The exit dialog: the picker grammar, with the affected executions between
/// its summary and its choices.
fn exit_content(
    ov: &ExitConfirmOverlay,
    theme: &Theme,
    width: usize,
    locale: crate::i18n::Locale,
) -> RawContent {
    let t = locale.text();
    let compact = ov.compact || width < 60;
    // A stable kind column keeps the labels of different task types aligned;
    // below this width the column costs more than it explains, so it collapses
    // to a single separator.
    let kind_width: usize = if width >= 36 { 10 } else { 0 };
    let total = ov.impact.tasks.len();
    let max_tasks = if compact { 3 } else { EXIT_TASK_ROWS };
    let mut extra: Vec<Line<'static>> = Vec::with_capacity(total.min(max_tasks) + 2);
    for task in ov.impact.tasks.iter().take(max_tasks) {
        let kind = match task.kind {
            crate::exit::ExitTaskKind::AgentTurn => t.exit_kind_turn,
            crate::exit::ExitTaskKind::BackgroundTask => t.exit_kind_background,
            crate::exit::ExitTaskKind::UserShell => t.exit_kind_shell,
        };
        let prefix = if kind_width == 0 {
            format!("  {kind}  ")
        } else {
            format!(
                "  {kind}{}  ",
                " ".repeat(kind_width.saturating_sub(UnicodeWidthStr::width(kind)))
            )
        };
        let used = UnicodeWidthStr::width(prefix.as_str());
        let elapsed = task
            .elapsed_ms
            .filter(|_| width >= 48)
            .map(crate::presentation::disclosure::format_duration);
        let suffix_width = elapsed
            .as_deref()
            .map(|text| UnicodeWidthStr::width(text) + 2)
            .unwrap_or(0);
        let label = if task.label.is_empty() {
            kind.to_string()
        } else {
            task.label.clone()
        };
        let room = width.saturating_sub(used + suffix_width).max(1);
        let mut spans = vec![Span::styled(
            prefix,
            Style::default().fg(theme.text.secondary),
        )];
        spans.push(Span::styled(
            truncate_display(&label, room),
            Style::default().fg(theme.text.primary),
        ));
        if let Some(elapsed) = elapsed {
            spans.push(Span::styled(
                format!("  {elapsed}"),
                Style::default().fg(theme.text.secondary),
            ));
        }
        extra.push(Line::from(spans));
    }
    let hidden = total.saturating_sub(total.min(max_tasks));
    if hidden > 0 {
        extra.push(Line::from(Span::styled(
            format!("  {}", t.exit_more_tasks.replace("{}", &hidden.to_string())),
            Style::default().fg(theme.text.secondary),
        )));
    }
    if !compact {
        extra.push(Line::from(""));
    }
    selection_content_with_extra(&ov.model, theme, width, locale, extra, compact)
}

/// The top edge of every interaction: approval, clarification, and the pickers.
/// It is the boundary between the conversation and the decision, so all of them
/// draw the same rule.
fn decision_rule(theme: &Theme, width: usize) -> Line<'static> {
    // The ordinary conversation ink — the same one the transcript's own rules
    // and the composer's frame wear. The focused border colour would read as a
    // second frame around the block instead of the line it starts on.
    Line::from(Span::styled(
        "─".repeat(width),
        Style::default().fg(theme.border.normal),
    ))
}

fn definition_trust_content(
    ov: &DefinitionTrustOverlay,
    theme: &Theme,
    width: usize,
    locale: crate::i18n::Locale,
) -> RawContent {
    use leveler_client_protocol::UiDefinitionTrustState;
    let t = locale.text();
    let req = &ov.request;
    let mut lines: Vec<Line> = Vec::new();
    lines.push(decision_rule(theme, width));
    lines.push(Line::from(vec![
        Span::styled(
            format!("{}: ", t.trust.overlay_needs),
            Style::default().fg(theme.text.muted),
        ),
        Span::styled(
            leveler_definition_trust::sanitize_line(&req.display),
            Style::default()
                .fg(theme.text.primary)
                .add_modifier(Modifier::BOLD),
        ),
    ]));
    lines.push(Line::from(vec![
        Span::styled(
            format!("{}: ", t.trust.overlay_source),
            Style::default().fg(theme.text.muted),
        ),
        Span::styled(
            leveler_definition_trust::sanitize_line(&format!("{} · {}", req.source, req.location)),
            Style::default().fg(theme.text.secondary),
        ),
    ]));
    let state = match req.state {
        UiDefinitionTrustState::Unapproved => t.trust.state_unapproved,
        UiDefinitionTrustState::Changed => t.trust.state_changed,
        UiDefinitionTrustState::StoreUnavailable => t.trust.state_unavailable,
        UiDefinitionTrustState::Other => t.trust.state_unreadable,
    };
    lines.push(Line::from(vec![
        Span::styled(
            format!("{}: ", t.trust.overlay_state),
            Style::default().fg(theme.text.muted),
        ),
        Span::styled(
            state,
            Style::default().fg(if matches!(req.state, UiDefinitionTrustState::Changed) {
                theme.status.warning
            } else {
                theme.text.secondary
            }),
        ),
    ]));
    lines.push(Line::from(""));
    let total = 3;
    let labels = [
        t.trust.overlay_once,
        t.trust.overlay_trust,
        t.trust.overlay_deny,
    ];
    let mut cursor_row = None;
    let mut focus_first = None;
    let mut focus_last = None;
    for (index, label) in labels.iter().enumerate() {
        let row = lines.len();
        focus_first.get_or_insert(row);
        focus_last = Some(row);
        let text = format!("{} {label}", option_number(index, total));
        if index == ov.cursor() {
            lines.push(Line::from(vec![
                Span::styled(
                    format!("{} ", crate::presentation::tokens::FOCUS_CURSOR),
                    Style::default().fg(theme.accent.primary),
                ),
                Span::styled(
                    text,
                    Style::default()
                        .fg(theme.text.primary)
                        .add_modifier(Modifier::BOLD),
                ),
            ]));
            cursor_row = Some(row);
        } else {
            lines.push(Line::from(Span::raw(format!("  {text}"))));
        }
    }
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        if ov.detail_open {
            format!("v {}", t.trust.overlay_hide)
        } else {
            format!("v {}", t.trust.overlay_view)
        },
        Style::default().fg(theme.accent.primary),
    )));
    lines.push(Line::from(Span::styled(
        t.trust.overlay_withheld,
        Style::default().fg(theme.text.muted),
    )));
    if ov.detail_open {
        lines.push(Line::from(""));
        let changed = matches!(req.state, UiDefinitionTrustState::Changed);
        let body: Vec<String> = if changed {
            match &req.approved_content {
                Some(old) => leveler_definition_trust::unified_diff(old, &req.current_content, 400)
                    .unwrap_or_else(|| vec!["(too large to diff here)".to_string()]),
                None => vec![t.trust.no_snapshot.to_string()],
            }
        } else {
            req.current_content
                .lines()
                .map(leveler_definition_trust::sanitize_line)
                .collect()
        };
        let header = if changed {
            t.trust.diff
        } else {
            t.trust.content
        };
        lines.push(Line::from(Span::styled(
            header,
            Style::default()
                .fg(theme.accent.primary)
                .add_modifier(Modifier::BOLD),
        )));
        for line in body.iter().skip(ov.detail_scroll).take(60) {
            lines.push(Line::from(Span::styled(
                format!("  {line}"),
                Style::default().fg(theme.text.secondary),
            )));
        }
        if ov.detail_scroll + 60 < body.len() {
            lines.push(Line::from(Span::styled(
                "  … (PageDown for more)",
                Style::default().fg(theme.text.muted),
            )));
        }
    }
    let tail_from = Some(lines.len());
    lines.push(help_line(theme, t.trust.overlay_hint));
    RawContent {
        title: t.trust.overlay_title.to_string(),
        lines,
        cursor: None,
        cursor_row,
        focus_block: focus_first.zip(focus_last),
        tail_from,
    }
}

fn approval_content(
    ov: &ApprovalOverlay,
    theme: &Theme,
    width: usize,
    locale: crate::i18n::Locale,
) -> RawContent {
    let req = &ov.request;
    let mut lines: Vec<Line> = Vec::new();
    let t = locale.text();
    // The tool's name in the words the transcript already uses. The risk sits
    // on the same line, because that is why the prompt is open.
    let action = crate::tool_taxonomy::presentation_label(&req.tool, locale);
    let joined = req.risks.join(" · ");
    let headline_fits = req.risks.len() <= 1
        || UnicodeWidthStr::width(action.as_str()) + 3 + UnicodeWidthStr::width(joined.as_str())
            <= width;
    let mut spans = vec![Span::styled(
        action,
        Style::default().fg(theme.text.primary),
    )];
    if headline_fits && !req.risks.is_empty() {
        spans.push(Span::styled(
            format!(" · {joined}"),
            Style::default().fg(theme.status.warning),
        ));
    }
    lines.push(decision_rule(theme, width));
    lines.push(Line::from(spans));
    // Several consequences do not share the headline: a wrap would split one
    // of them mid-phrase. Each stays a whole line.
    if !headline_fits {
        for risk in &req.risks {
            lines.push(Line::from(Span::styled(
                format!("  {risk}"),
                Style::default().fg(theme.status.warning),
            )));
        }
    }
    // The command is the thing being judged, so it is wrapped in full under
    // the headline. A summary stands in when the tool has no command line.
    let detail = req.command.clone().unwrap_or_else(|| req.summary.clone());
    let mut body_from = None;
    if !detail.trim().is_empty() {
        lines.push(Line::from(""));
        body_from = Some(lines.len());
        for piece in crate::render::text::wrap(&detail, width.saturating_sub(2).max(8)) {
            lines.push(Line::from(Span::raw(format!("  {piece}"))));
        }
    }
    lines.push(Line::from(""));
    let options = ov.options(t);
    let total = options.len();
    let mut option_rows: Vec<(usize, usize)> = Vec::new();
    let mut cursor_row: Option<usize> = None;
    for (i, (label, is_cursor)) in options.into_iter().enumerate() {
        let row = lines.len();
        let text = format!("{} {label}", option_number(i, total));
        if is_cursor {
            // The cursor is the focus. A full-row bar painted a gray slab
            // behind one choice and fought the composer frame.
            lines.push(Line::from(vec![
                Span::styled(
                    format!("{} ", crate::presentation::tokens::FOCUS_CURSOR),
                    Style::default().fg(theme.accent.primary),
                ),
                Span::styled(
                    text,
                    Style::default()
                        .fg(theme.text.primary)
                        .add_modifier(Modifier::BOLD),
                ),
            ]));
            cursor_row = Some(row);
        } else {
            lines.push(Line::from(Span::raw(format!("  {text}"))));
        }
        option_rows.push((row, row));
    }
    // The command and the choices are one decision. When they fit, keep them
    // together so the command does not scroll away from the row that runs it.
    let focus_block = option_rows
        .first()
        .zip(option_rows.last())
        .map(|(first, last)| (body_from.unwrap_or(first.0), last.1));
    let tail_from = Some(lines.len());
    lines.push(help_line(theme, t.approval_hint_plain));
    RawContent {
        title: t.overlay_approval.to_string(),
        lines,
        cursor: None,
        cursor_row,
        focus_block,
        tail_from,
    }
}

fn help_line(theme: &Theme, text: &str) -> Line<'static> {
    Line::from(Span::styled(
        text.to_string(),
        Style::default().fg(theme.text.secondary),
    ))
}

#[cfg(test)]
mod layout_tests {
    use super::*;
    use crate::overlay::approval::ApprovalOverlay;
    use leveler_client_protocol::{
        ApprovalId, ClarificationId, UiApprovalRequest, UiClarificationQuestion,
        UiClarificationRequest,
    };
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    fn overlay(summary: &str) -> Overlay {
        Overlay::Approval(Box::new(ApprovalOverlay::new(UiApprovalRequest {
            grant: None,
            requires_human_consent: false,
            id: ApprovalId::new("r1"),
            tool: "shell_command".into(),
            summary: summary.into(),
            command: Some(
                "rm -rf src/main.rs && ls src/ && git status --short && echo done".into(),
            ),
            risks: vec!["可能造成破坏性变更".into()],
            reason_code: None,
            call_id: None,
            always_persists: true,
        })))
    }

    /// A resource-bound approval renders the consequences the runtime projected
    /// and nothing from the binding it matches on: the prompt ignores `grant`
    /// even when it is present.
    #[test]
    fn a_resource_bound_approval_shows_consequences_and_no_authorization_data() {
        let ov = Overlay::Approval(Box::new(ApprovalOverlay::new(UiApprovalRequest {
            id: ApprovalId::new("r-grant"),
            tool: "shell_command".into(),
            summary: "push origin".into(),
            command: Some("git push github main".into()),
            reason_code: None,
            risks: vec![
                "将访问网络".into(),
                "修改远端仓库 github".into(),
                "目标 github.com/dengmengmian/devorder".into(),
                "使用 github.com 的 Git 凭据".into(),
            ],
            call_id: None,
            always_persists: false,
            requires_human_consent: false,
            grant: Some(leveler_coding_grants::GrantRequest {
                project_identity: "sha256:project-identity".into(),
                bindings: vec![leveler_coding_grants::GrantBinding {
                    capability: leveler_coding_grants::Capability::RemoteMutate,
                    resource: leveler_coding_grants::ResourceIdentity::ConfiguredRemote {
                        repository: "sha256:repository-identity".into(),
                        remote_name: "github".into(),
                        canonical_url: "https://github.com/dengmengmian/devorder.git".into(),
                        transport: "https".into(),
                    },
                }],
            }),
        })));
        let (_, lines, _) = content_lines(&ov, &Theme::no_color(), 100, crate::i18n::Locale::Zh);
        let screen: String = lines
            .iter()
            .map(|line| {
                line.spans
                    .iter()
                    .map(|span| span.content.as_ref())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n");
        for expected in [
            "git push github main",
            "修改远端仓库 github",
            "目标 github.com/dengmengmian/devorder",
            "使用 github.com 的 Git 凭据",
            "此项目内始终允许",
        ] {
            assert!(screen.contains(expected), "{expected} missing:\n{screen}");
        }
        for leaked in [
            "Project:",
            "Capability:",
            "Resource:",
            "sha256",
            "remote.mutate",
            "remote_mutate",
            "旧项目规则",
            "{",
        ] {
            assert!(!screen.contains(leaked), "{leaked} leaked:\n{screen}");
        }
    }

    fn frame_of(ov: &Overlay, w: u16, h: u16) -> Vec<String> {
        let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
        let theme = Theme::default();
        term.draw(|f| render_overlay(f, f.area(), ov, &theme, crate::i18n::Locale::Zh))
            .unwrap();
        let buf = term.backend().buffer().clone();
        let mut out = Vec::new();
        for y in 0..h {
            let mut line = String::new();
            let mut x = 0;
            while x < w {
                let sym = buf.cell((x, y)).map(|c| c.symbol()).unwrap_or(" ");
                line.push_str(sym);
                // A double-width grapheme owns the next cell; skip it.
                x += unicode_width::UnicodeWidthStr::width(sym).max(1) as u16;
            }
            out.push(line.trim_end().to_string());
        }
        out
    }

    fn mode_picker() -> Overlay {
        Overlay::ModePicker(Box::new(SelectionModel::new(
            "选择权限模式",
            vec![
                SelectionOption::new("request_approval", "请求批准")
                    .description("始终询问：外写文件、用网、危险命令都要你点同意"),
                SelectionOption::new("assisted", "替我审批")
                    .description("半自动：读写/联网/shell（含 git push）自动执行，仅删除/提权/打开外部应用询问")
                    .current(true),
                SelectionOption::new("full_access", "完全访问")
                    .description("免审批：读写、危险命令、删除、记忆写入全部自动执行"),
            ],
            false,
        )))
    }

    #[test]
    fn every_overlay_is_a_bare_prompt() {
        // One shape for every decision surface. A framed dialog for some and a
        // bare prompt for others makes the same key mean different things
        // depending on which one happens to be open.
        let screen = frame_of(&mode_picker(), 110, 32).join("\n");
        assert!(
            !screen.contains('┌') && !screen.contains('│') && !screen.contains('╭'),
            "picker should not be boxed:\n{screen}"
        );
    }

    #[test]
    fn a_picker_row_never_spills_past_its_column() {
        // The mode descriptions are long enough to wrap; a wrapped row that
        // falls back to column 0 reads as a new option rather than the rest of
        // this one.
        let lines = frame_of(&mode_picker(), 64, 32);
        for l in lines.iter().filter(|l| !l.trim().is_empty()) {
            assert!(
                unicode_width::UnicodeWidthStr::width(l.as_str()) <= 64,
                "row overflows the terminal: {l:?}"
            );
        }
        // Continuation of a description stays indented under it.
        let wrapped: Vec<&String> = lines
            .iter()
            .filter(|l| l.contains("自动执行") || l.contains("询问"))
            .collect();
        for l in &wrapped {
            let indent = l.len() - l.trim_start().len();
            assert!(indent >= 4, "description row is not indented: {l:?}");
        }
    }

    #[test]
    fn the_approval_is_a_compact_prompt_not_a_dialog_box() {
        // A decision the user makes many times a session should read like the
        // next line of the conversation, not interrupt it with a framed dialog
        // that eats a third of the screen.
        let lines = frame_of(&overlay(""), 110, 32);
        let painted: Vec<&String> = lines.iter().filter(|l| !l.trim().is_empty()).collect();
        assert!(
            painted.len() <= 10,
            "approval takes {} rows:\n{}",
            painted.len(),
            lines.join("\n")
        );
        let screen = lines.join("\n");
        assert!(
            !screen.contains('┌') && !screen.contains('│'),
            "approval should not be boxed:\n{screen}"
        );
        // Numbered choices: quick to hit, and they read as a question's answers.
        assert!(screen.contains("1."), "options must be numbered:\n{screen}");
        // Left-aligned with the transcript, not centred in the terminal.
        let first = painted.first().unwrap();
        assert!(
            first.trim().chars().all(|c| c == '─') && first.contains('─'),
            "the decision starts with a rule: {first:?}"
        );
        assert!(
            screen.contains("执行命令") && screen.contains("可能造成破坏性变更"),
            "headline names the tool and the risk:\n{screen}"
        );
        assert!(
            !screen.contains("等待审批"),
            "the card is the wait:\n{screen}"
        );
        assert!(
            screen.contains("Esc 拒绝"),
            "Esc denies, so the hint must say so:\n{screen}"
        );
    }

    #[test]
    fn the_decision_rule_is_the_ordinary_divider_and_focus_has_no_bar() {
        let theme = crate::theme::Theme::default();
        let Overlay::Approval(ov) = overlay("git push") else {
            panic!("approval");
        };
        let content = super::approval_content(&ov, &theme, 80, crate::i18n::Locale::Zh);
        assert_eq!(
            content.lines[0].spans[0].style.fg,
            Some(theme.border.normal),
            "the rule is the conversation's own divider, never the focus colour"
        );
        let focused = content
            .lines
            .iter()
            .find(|line| {
                line.spans
                    .iter()
                    .any(|span| span.content.contains("仅允许本次"))
            })
            .expect("allow once row");
        assert!(
            focused.spans.iter().all(|span| span.style.bg.is_none()),
            "no selection bar: {focused:?}"
        );
        assert!(
            focused.spans.iter().any(|span| span.content.contains('❯')),
            "the cursor still marks the row: {focused:?}"
        );
    }

    #[test]
    fn a_long_question_wraps_instead_of_clipping() {
        // Nothing draws a box any more; every card is still bounded by the
        // terminal, and its content must wrap rather than be cut.
        let long = "请确认这一步该怎么做，".repeat(6);
        let ov = Overlay::Clarification(Box::new(crate::overlay::ClarificationOverlay::new(
            leveler_client_protocol::UiClarificationRequest::single(
                leveler_client_protocol::ClarificationId::new("c1"),
                long.clone(),
                vec![],
            ),
        )));
        let screen = frame_of(&ov, 110, 32).join("\n");
        let flat: String = screen
            .chars()
            .filter(|c| !c.is_whitespace() && *c != '│')
            .collect();
        let want: String = long.chars().filter(|c| !c.is_whitespace()).collect();
        assert!(flat.contains(&want), "question was clipped:\n{screen}");
    }

    #[test]
    fn a_long_command_is_wrapped_in_full() {
        let long = "rm -rf ".to_string() + &"a/very/deeply/nested/path/".repeat(6) + "target";
        let ov = Overlay::Approval(Box::new(ApprovalOverlay::new(UiApprovalRequest {
            grant: None,
            requires_human_consent: false,
            id: ApprovalId::new("r1"),
            tool: "shell_command".into(),
            summary: String::new(),
            command: Some(long.clone()),
            risks: vec![],
            reason_code: None,
            call_id: None,
            always_persists: true,
        })));
        let lines = frame_of(&ov, 40, 40);
        let screen = lines.join("\n");
        let flat: String = screen.chars().filter(|c| !c.is_whitespace()).collect();
        let want: String = long.chars().filter(|c| !c.is_whitespace()).collect();
        assert!(flat.contains(&want), "the command is cut:\n{screen}");
        assert!(
            !screen.contains("Ctrl+O"),
            "the command is already on screen:\n{screen}"
        );
        assert!(
            lines.iter().filter(|l| l.contains("a/very")).count() > 1,
            "a long command wraps instead of staying on the headline:\n{screen}"
        );
    }

    #[test]
    fn an_empty_summary_leaves_no_empty_row() {
        let lines = frame_of(&overlay(""), 110, 32);
        assert!(
            !lines.iter().any(|l| l.contains("说明")),
            "an empty summary must not render a label with nothing after it"
        );
    }

    #[test]
    fn the_whole_command_is_on_screen_without_a_chord() {
        let long = "rm -rf ".to_string() + &"a/very/deeply/nested/path/".repeat(6) + "target";
        let ap = ApprovalOverlay::new(UiApprovalRequest {
            grant: None,
            requires_human_consent: false,
            id: ApprovalId::new("r1"),
            tool: "shell_command".into(),
            summary: String::new(),
            command: Some(long.clone()),
            risks: vec![],
            reason_code: None,
            call_id: None,
            always_persists: true,
        });
        let screen = frame_of(&Overlay::Approval(Box::new(ap)), 110, 40).join("\n");
        let flat: String = screen.chars().filter(|c| !c.is_whitespace()).collect();
        let want: String = long.chars().filter(|c| !c.is_whitespace()).collect();
        assert!(flat.contains(&want), "command is cut:\n{screen}");
    }

    #[test]
    fn a_summary_stands_in_when_there_is_no_command() {
        let ov = Overlay::Approval(Box::new(ApprovalOverlay::new(UiApprovalRequest {
            grant: None,
            requires_human_consent: false,
            id: ApprovalId::new("r1"),
            tool: "remember".into(),
            summary: "记住用户偏好".into(),
            command: None,
            risks: vec![],
            reason_code: None,
            call_id: None,
            always_persists: true,
        })));
        let screen = frame_of(&ov, 110, 32).join("\n");
        assert!(screen.contains("记住用户偏好"), "frame:\n{screen}");
    }

    // ── Numbered option rows ────────────────────────────────────────────────

    fn clarification_rows(ov: &ClarificationOverlay) -> Vec<String> {
        let overlay = Overlay::Clarification(Box::new(ov.clone()));
        let (_, lines, _) =
            content_lines(&overlay, &Theme::no_color(), 100, crate::i18n::Locale::Zh);
        lines
            .iter()
            .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
            .collect()
    }

    fn single_choice(options: &[&str]) -> ClarificationOverlay {
        ClarificationOverlay::new(UiClarificationRequest::single(
            ClarificationId::new("c1"),
            "选哪个？",
            options.iter().map(|s| (*s).to_string()).collect(),
        ))
    }

    /// Display column where a label starts in its rendered row.
    fn label_col(rows: &[String], needle: &str) -> usize {
        let row = rows
            .iter()
            .find(|r| r.contains(needle))
            .unwrap_or_else(|| panic!("no row for {needle}: {rows:#?}"));
        let byte = row.find(needle).unwrap();
        UnicodeWidthStr::width(&row[..byte])
    }

    /// The label starts in the same column whether or not the row is focused:
    /// a focus marker that appears/disappears must not shift the text.
    #[test]
    fn single_choice_options_are_numbered_under_a_stable_focus_column() {
        let rows = clarification_rows(&single_choice(&["Go", "TypeScript", "Python", "Rust"]));
        assert!(rows.iter().any(|r| r.contains("❯ 1. Go")), "{rows:#?}");
        assert!(
            rows.iter().any(|r| r.contains("  2. TypeScript")),
            "{rows:#?}"
        );
        assert!(rows.iter().any(|r| r.contains("  4. Rust")), "{rows:#?}");
        assert_eq!(label_col(&rows, "Go"), label_col(&rows, "Python"));
        assert_eq!(label_col(&rows, "Go"), label_col(&rows, "Rust"));
    }

    /// Colour is never the only signal. With no colour at all (a monochrome
    /// terminal), the focused row is still the one carrying the cursor glyph,
    /// and a multi-choice row still shows its own tick box: the focus and the
    /// selection stay readable without a background or a hue.
    #[test]
    fn focus_and_selection_survive_without_colour() {
        let theme = Theme::no_color();
        let rows = |ov: &Overlay| -> Vec<String> {
            content_lines(ov, &theme, 100, crate::i18n::Locale::Zh)
                .1
                .iter()
                .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
                .collect()
        };
        let one_focused = |rows: &[String]| -> String {
            let focused: Vec<&String> = rows.iter().filter(|r| r.contains('❯')).collect();
            assert_eq!(focused.len(), 1, "exactly one row is focused: {rows:#?}");
            focused[0].clone()
        };

        let single = rows(&Overlay::Clarification(Box::new(single_choice(&[
            "一", "二", "三",
        ]))));
        assert!(one_focused(&single).contains("❯ 1. 一"), "{single:#?}");

        let multi = Overlay::Clarification(Box::new(ClarificationOverlay::new(
            UiClarificationRequest {
                id: ClarificationId::new("c-multi"),
                question: "选几个".into(),
                options: Vec::new(),
                questions: vec![UiClarificationQuestion {
                    header: "范围".into(),
                    question: "选几个".into(),
                    kind: leveler_client_protocol::ClarificationQuestionKind::Multi,
                    options: vec!["甲".into(), "乙".into()],
                    allow_other: false,
                    min_choices: 0,
                    max_choices: None,
                }],
            },
        )));
        let multi = rows(&multi);
        assert!(one_focused(&multi).contains("❯ 1. [ ] 甲"), "{multi:#?}");
        assert!(
            multi.iter().any(|r| r.contains("  2. [ ] 乙")),
            "the unfocused row keeps its own tick box: {multi:#?}"
        );

        let picker = rows(&mode_picker());
        assert!(one_focused(&picker).contains("❯ 1. "), "{picker:#?}");
    }

    #[test]
    fn a_single_option_still_gets_a_number() {
        let rows = clarification_rows(&single_choice(&["Only"]));
        assert!(rows.iter().any(|r| r.contains("❯ 1. Only")), "{rows:#?}");
    }

    /// 9 → 10 must not shift the label: the number column is padded from the
    /// option count, not from the row's own digit count.
    #[test]
    fn two_digit_options_keep_every_label_in_one_column() {
        let labels: Vec<String> = (1..=12).map(|i| format!("Opt{i:02}")).collect();
        let refs: Vec<&str> = labels.iter().map(String::as_str).collect();
        let rows = clarification_rows(&single_choice(&refs));
        assert!(rows.iter().any(|r| r.contains(" 9. Opt09")), "{rows:#?}");
        assert!(rows.iter().any(|r| r.contains("10. Opt10")), "{rows:#?}");
        assert!(rows.iter().any(|r| r.contains("11. Opt11")), "{rows:#?}");
        assert_eq!(label_col(&rows, "Opt01"), label_col(&rows, "Opt09"));
        assert_eq!(label_col(&rows, "Opt09"), label_col(&rows, "Opt10"));
        assert_eq!(label_col(&rows, "Opt10"), label_col(&rows, "Opt12"));
    }

    /// 99 / 100 options: the column widens once, so every label still lines up.
    #[test]
    fn the_number_column_widens_with_the_option_count() {
        assert_eq!(option_number(0, 9), "1.");
        assert_eq!(option_number(8, 9), "9.");
        assert_eq!(option_number(9, 10), "10.");
        assert_eq!(option_number(0, 100), "  1.");
        assert_eq!(option_number(98, 99), "99.");
        assert_eq!(option_number(99, 100), "100.");
        assert_eq!(option_number_width(100), 3);
    }

    /// A multi-choice keeps this project's `[x]` / `[ ]` vocabulary and puts
    /// the stable number before it; focus and selection stay separate marks.
    #[test]
    fn multi_choice_numbers_sit_before_the_selection_box() {
        let mut ov = ClarificationOverlay::new(UiClarificationRequest {
            id: ClarificationId::new("c1"),
            question: "选哪些？".into(),
            options: Vec::new(),
            questions: vec![UiClarificationQuestion {
                header: "范围".into(),
                question: "选哪些？".into(),
                kind: ClarificationQuestionKind::Multi,
                options: vec!["Go".into(), "Python".into()],
                allow_other: false,
                min_choices: 0,
                max_choices: None,
            }],
        });
        ov.on_key(KeyEvent::new(KeyCode::Char(' '), KeyModifiers::empty()));
        ov.on_key(KeyEvent::new(KeyCode::Down, KeyModifiers::empty()));
        let rows = clarification_rows(&ov);
        assert!(rows.iter().any(|r| r.contains("  1. [x] Go")), "{rows:#?}");
        assert!(
            rows.iter().any(|r| r.contains("❯ 2. [ ] Python")),
            "{rows:#?}"
        );
    }

    /// The free-text `其他…` row is part of the same list, so it numbers with
    /// it instead of floating unanchored under the options.
    #[test]
    fn the_other_row_is_numbered_like_an_option() {
        let rows = clarification_rows(&single_choice(&["Go", "Python"]));
        assert!(
            rows.iter().any(|r| r.contains("  3. 自己输入…")),
            "{rows:#?}"
        );
    }

    // ── I-01 · Focused item is always visible ──────────────────────────────

    fn picker(count: usize) -> Overlay {
        let options: Vec<SelectionOption> = (0..count)
            .map(|i| SelectionOption::new(format!("m{i}"), format!("模型 {i}")))
            .collect();
        let model = SelectionModel::new("选择模型", options, false);
        Overlay::ModelPicker(Box::new(model))
    }

    fn focus_row<'a>(lines: &'a [String], needle: &str) -> &'a String {
        lines
            .iter()
            .find(|line| line.contains(needle))
            .unwrap_or_else(|| panic!("no row for {needle}:\n{}", lines.join("\n")))
    }

    /// A tall approval is scrolled so the default focus (Allow once) and the keys that
    /// resolve it stay on screen. Before this, the tail was clipped and Down moved
    /// a cursor nobody could see.
    #[test]
    fn a_tall_approval_keeps_its_decision_block_and_hint_visible() {
        let long = "rm -rf ".to_string() + &"a/very/deeply/nested/path/".repeat(20) + "target";
        let ap = ApprovalOverlay::new(UiApprovalRequest {
            grant: None,
            requires_human_consent: false,
            id: ApprovalId::new("r1"),
            tool: "shell_command".into(),
            summary: String::new(),
            command: Some(long),
            risks: vec!["风险甲".into(), "风险乙".into()],
            reason_code: None,
            call_id: None,
            always_persists: true,
        });
        let screen = frame_of(&Overlay::Approval(Box::new(ap)), 80, 16);
        assert!(
            screen
                .iter()
                .any(|l| l.contains("仅允许本次") && l.contains('❯')),
            "the focused Allow once scrolled off:\n{}",
            screen.join("\n")
        );
        assert!(
            screen.iter().any(|l| l.contains("Esc 拒绝")),
            "the decision hint scrolled off:\n{}",
            screen.join("\n")
        );
    }

    /// Downs on a small clarification move the cursor into a row that scrolls
    /// into view, so the `❯` marker is never nowhere on screen.
    #[test]
    fn a_deep_clarification_cursor_scrolls_into_view() {
        let mut ov = single_choice(&["一", "二", "三", "四", "五", "六", "七", "八"]);
        for _ in 0..7 {
            ov.on_key(KeyEvent::new(KeyCode::Down, KeyModifiers::empty()));
        }
        let screen = frame_of(&Overlay::Clarification(Box::new(ov)), 80, 8);
        let row = focus_row(&screen, "八");
        assert!(row.contains('❯'), "the focused option is unmarked: {row:?}");
    }

    /// A long picker scrolls with its cursor instead of stranding the focused
    /// row below the fold.
    #[test]
    fn a_deep_picker_cursor_scrolls_the_list() {
        let ov = picker(12);
        let mut model = match ov {
            Overlay::ModelPicker(model) => model,
            _ => unreachable!(),
        };
        for _ in 0..11 {
            model.on_key(KeyEvent::new(KeyCode::Down, KeyModifiers::empty()));
        }
        let screen = frame_of(&Overlay::ModelPicker(model), 80, 8);
        let row = focus_row(&screen, "模型 11");
        assert!(row.contains('❯'), "the focused option is unmarked: {row:?}");
    }

    /// Resizing re-derives the offset from the current focus, so a row that was
    /// visible at 100×30 stays visible at 80×8 without resetting the cursor.
    #[test]
    fn resize_keeps_the_focused_row_visible() {
        let ov = picker(12);
        let mut model = match ov {
            Overlay::ModelPicker(model) => model,
            _ => unreachable!(),
        };
        for _ in 0..11 {
            model.on_key(KeyEvent::new(KeyCode::Down, KeyModifiers::empty()));
        }
        let ov = Overlay::ModelPicker(model);
        for (w, h) in [(100, 30), (80, 24), (80, 16), (60, 16)] {
            let screen = frame_of(&ov, w, h);
            let row = focus_row(&screen, "模型 11");
            assert!(
                row.contains('❯'),
                "{w}×{h}: the focused row scrolled off:\n{}",
                screen.join("\n")
            );
        }
    }

    /// The offset primitive itself: for any cursor and viewport, the cursor is
    /// inside the drawn body rows.
    #[test]
    fn the_window_offset_always_contains_the_cursor_row() {
        let total = 40;
        for height in 2..=20usize {
            for cursor in 0..total - 1 {
                let window = overlay_window(total, height, Some(cursor), None, 1);
                assert!(
                    window.offset <= cursor && cursor < window.offset + window.body,
                    "height={height} cursor={cursor} window={window:?}"
                );
            }
        }
    }

    /// When the decision block fits, the offset keeps the whole block visible
    /// rather than only the focused row.
    #[test]
    fn the_window_keeps_a_fitting_decision_block_together() {
        let window = overlay_window(40, 10, Some(29), Some((25, 29)), 1);
        assert!(window.offset <= 25, "block start scrolled off: {window:?}");
        assert!(
            window.offset + window.body > 29,
            "block end scrolled off: {window:?}"
        );
    }

    fn question(header: &str, kind: ClarificationQuestionKind) -> UiClarificationQuestion {
        UiClarificationQuestion {
            header: header.into(),
            question: format!("{header}？"),
            kind,
            options: vec!["A".into(), "B".into()],
            allow_other: false,
            min_choices: 0,
            max_choices: None,
        }
    }

    fn multi_question(questions: Vec<UiClarificationQuestion>) -> ClarificationOverlay {
        ClarificationOverlay::new(UiClarificationRequest {
            id: ClarificationId::new("c1"),
            question: "需要你的选择".into(),
            options: Vec::new(),
            questions,
        })
    }

    fn hint_row(rows: &[String]) -> &str {
        rows.iter()
            .rev()
            .find(|r| r.contains("Esc"))
            .unwrap_or_else(|| panic!("no hint row: {rows:#?}"))
    }

    /// With one question, `Tab`/`Shift+Tab` switch to nothing, so the hint must
    /// not advertise a key that does nothing. The keyboard contract is
    /// unchanged; only the words are.
    #[test]
    fn a_single_question_hint_does_not_advertise_tab() {
        let rows = clarification_rows(&single_choice(&["A", "B"]));
        let hint = hint_row(&rows);
        assert!(hint.contains("Esc"), "hint present: {hint:?}");
        assert!(
            !hint.contains("Tab"),
            "single question must not advertise Tab: {hint:?}"
        );
    }

    /// Single-question variants of the multi-select and free-text shapes too.
    #[test]
    fn a_single_question_hint_for_multi_and_text_shapes_omits_tab() {
        let multi = multi_question(vec![question("范围", ClarificationQuestionKind::Multi)]);
        let hint = hint_row(&clarification_rows(&multi)).to_string();
        assert!(hint.contains("Space"), "multi hint keeps Space: {hint:?}");
        assert!(!hint.contains("Tab"), "multi single hint: {hint:?}");

        let text = multi_question(vec![question("补充", ClarificationQuestionKind::Text)]);
        let hint = hint_row(&clarification_rows(&text)).to_string();
        assert!(!hint.contains("Tab"), "text single hint: {hint:?}");
    }

    /// Two or more questions still switch with Tab, so the hint keeps it.
    #[test]
    fn multiple_questions_still_advertise_tab() {
        let ov = multi_question(vec![
            question("一", ClarificationQuestionKind::Single),
            question("二", ClarificationQuestionKind::Single),
        ]);
        let hint = hint_row(&clarification_rows(&ov)).to_string();
        assert!(
            hint.contains("Tab"),
            "multi-question hint keeps Tab: {hint:?}"
        );
    }

    // ── The answer field ────────────────────────────────────────────────────

    fn text_overlay(field: &str) -> Overlay {
        let mut overlay = ClarificationOverlay::new(UiClarificationRequest {
            id: ClarificationId::new("c-field"),
            question: "把日志发我".into(),
            options: Vec::new(),
            questions: vec![UiClarificationQuestion {
                header: "补充要求".into(),
                question: "把日志发我".into(),
                kind: leveler_client_protocol::ClarificationQuestionKind::Text,
                options: Vec::new(),
                allow_other: false,
                min_choices: 0,
                max_choices: None,
            }],
        });
        if !field.is_empty() {
            overlay.insert_text(field);
        }
        Overlay::Clarification(Box::new(overlay))
    }

    /// Rows that are a horizontal rule and nothing else, top to bottom.
    fn rule_rows<'a>(lines: &'a [Line<'static>]) -> Vec<&'a Line<'static>> {
        lines
            .iter()
            .filter(|line| {
                !line.spans.is_empty()
                    && line.spans.iter().all(|span| {
                        !span.content.is_empty() && span.content.chars().all(|c| c == '─')
                    })
            })
            .collect()
    }

    fn rule_indexes(lines: &[Line<'static>]) -> Vec<usize> {
        lines
            .iter()
            .enumerate()
            .filter(|(_, line)| {
                !line.spans.is_empty()
                    && line.spans.iter().all(|span| {
                        !span.content.is_empty() && span.content.chars().all(|c| c == '─')
                    })
            })
            .map(|(index, _)| index)
            .collect()
    }

    /// The rows painted with the field's own surface: the answer's plane.
    fn field_rows(lines: &[Line<'static>], theme: &Theme) -> Vec<String> {
        lines
            .iter()
            .filter(|line| {
                line.spans
                    .iter()
                    .any(|span| span.style.bg == Some(theme.surface.input))
            })
            .map(|line| {
                line.spans
                    .iter()
                    .map(|span| span.content.as_ref())
                    .collect()
            })
            .collect()
    }

    fn flat(lines: &[Line<'static>]) -> String {
        lines
            .iter()
            .flat_map(|line| line.spans.iter())
            .map(|span| span.content.as_ref())
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// The answer is typed into a surface of its own, between two separators,
    /// inside a block that opens on the boundary rule every interaction opens
    /// on. The prompt's internals are nowhere in it.
    #[test]
    fn a_clarification_field_is_a_surface_of_its_own() {
        let theme = Theme::default();
        let (_, lines, _) = content_lines(
            &text_overlay("看看 runtime handover"),
            &theme,
            40,
            crate::i18n::Locale::Zh,
        );
        let field = field_rows(&lines, &theme);
        assert_eq!(field.len(), 1, "one answer row: {lines:?}");
        assert!(
            field[0].starts_with("> 看看 runtime handover"),
            "{}",
            field[0]
        );
        // Top to bottom: the block's boundary rule, then the field's own two.
        let rules = rule_indexes(&lines);
        assert_eq!(rules.len(), 3, "block rule + field edges: {lines:?}");
        let field_row = lines
            .iter()
            .position(|line| {
                line.spans
                    .iter()
                    .any(|span| span.style.bg == Some(theme.surface.input))
            })
            .expect("the field row");
        assert_eq!(rules[0], 0, "the block opens on its rule: {lines:?}");
        assert_eq!(
            (rules[1], rules[2]),
            (field_row - 1, field_row + 1),
            "the field is separated above and below: {lines:?}"
        );
        let screen = flat(&lines);
        for leaked in ["Project:", "Capability:", "sha256", "{"] {
            assert!(!screen.contains(leaked), "{leaked} leaked:\n{screen}");
        }
    }

    /// A folded paste is one row: a pasted log never becomes the whole modal.
    #[test]
    fn a_folded_paste_takes_one_row() {
        let theme = Theme::default();
        let payload: String = (1..=977).map(|line| format!("line {line}\n")).collect();
        let (_, lines, _) =
            content_lines(&text_overlay(&payload), &theme, 40, crate::i18n::Locale::Zh);
        let field = field_rows(&lines, &theme);
        assert_eq!(field.len(), 1, "{lines:?}");
        assert!(field[0].contains("[Pasted: 977 lines]"), "{}", field[0]);
    }

    /// However long the answer is, the field shows its cap and keeps the caret
    /// on a row that is on screen.
    #[test]
    fn a_long_answer_is_capped_and_keeps_its_caret_visible() {
        let theme = Theme::default();
        let (_, lines, cursor) = content_lines(
            &text_overlay(&"word ".repeat(200)),
            &theme,
            40,
            crate::i18n::Locale::Zh,
        );
        let field = field_rows(&lines, &theme);
        assert!(
            (1..=FIELD_MAX_ROWS).contains(&field.len()),
            "the field shows at most its cap, got {}: {field:?}",
            field.len()
        );
        let (row, col) = cursor.expect("a text field needs a caret");
        assert!(row < lines.len(), "caret row {row} is on screen");
        assert!(col < 40, "caret column {col} stays inside the width");
    }

    /// A narrow terminal wraps the answer instead of overflowing the row.
    #[test]
    fn a_narrow_field_wraps_within_its_width() {
        for width in [10usize, 16, 24] {
            let theme = Theme::default();
            let (_, lines, _) = content_lines(
                &text_overlay("中文和 latin 混排的答案"),
                &theme,
                width,
                crate::i18n::Locale::Zh,
            );
            for row in field_rows(&lines, &theme) {
                let cols: usize = UnicodeWidthStr::width(row.as_str());
                assert!(
                    cols <= width,
                    "a {cols}-column row in a {width}-column field: {row:?}"
                );
            }
        }
    }

    /// No rule in the block is a focus signal: the boundary rule the block
    /// opens on and the field's own two edges are all the ordinary divider ink
    /// — a boundary on the same footing as every other in the TUI — and the
    /// only thing in the accent is the prompt marker and the caret. Bright
    /// rules read as a selected button and out-shout the question.
    #[test]
    fn the_field_s_edges_are_not_a_focus_signal() {
        let theme = Theme::default();
        let (_, lines, _) = content_lines(&text_overlay("hi"), &theme, 40, crate::i18n::Locale::Zh);
        let rules = rule_rows(&lines);
        assert_eq!(
            rules.len(),
            3,
            "the block rule and the field's two edges: {lines:?}"
        );
        for rule in rules {
            for span in &rule.spans {
                assert_eq!(
                    span.style.fg,
                    Some(theme.border.normal),
                    "an ordinary divider: {rule:?}"
                );
                assert_ne!(span.style.fg, Some(theme.border.focus));
            }
        }
        // The focus cue that is meant to be seen: the prompt marker.
        let field = field_rows(&lines, &theme);
        assert!(field[0].starts_with("> "), "{}", field[0]);
        let marker = lines
            .iter()
            .flat_map(|line| line.spans.iter())
            .find(|span| span.content.as_ref() == "> ")
            .expect("the prompt marker");
        assert_eq!(marker.style.fg, Some(theme.accent.primary));
    }

    // ── The search box ──────────────────────────────────────────────────────

    fn searchable_picker(query: &str) -> Overlay {
        let mut model = SelectionModel::new(
            "选择模型",
            vec![
                SelectionOption::new("deepseek/v3", "deepseek/v3"),
                SelectionOption::new("glm/5", "glm/5"),
            ],
            true,
        );
        model.insert_query_text(query);
        Overlay::ModelPicker(Box::new(model))
    }

    /// The caret is where the caret is. It used to be pinned a fixed eight
    /// columns past the end of the query, which is the wrong column for every
    /// query and off the card for a long one.
    #[test]
    fn a_search_box_places_the_caret_where_it_is() {
        let theme = Theme::default();
        let prefix_w = UnicodeWidthStr::width(crate::i18n::Locale::Zh.text().picker_search);
        let (_, lines, cursor) = content_lines(
            &searchable_picker("glm"),
            &theme,
            40,
            crate::i18n::Locale::Zh,
        );
        let lane = lines
            .iter()
            .position(|line| {
                line.spans.iter().any(|span| {
                    span.content.as_ref() == crate::i18n::Locale::Zh.text().picker_search
                })
            })
            .expect("the search lane");
        assert_eq!(cursor, Some((lane, prefix_w + 3)), "after the query text");
        // Each Chinese character is two columns, and the label is not eight
        // columns wide in this locale either.
        let (_, _, cursor) = content_lines(
            &searchable_picker("模型"),
            &theme,
            40,
            crate::i18n::Locale::Zh,
        );
        assert_eq!(cursor, Some((lane, prefix_w + 4)));
        // The caret follows the caret, not the end of the text.
        let mut model = SelectionModel::new(
            "选择模型",
            vec![SelectionOption::new("deepseek/v3", "deepseek/v3")],
            true,
        );
        model.insert_query_text("ab");
        model.on_key(crossterm::event::KeyEvent::new(
            crossterm::event::KeyCode::Left,
            crossterm::event::KeyModifiers::empty(),
        ));
        let (_, lines, cursor) = content_lines(
            &Overlay::ModelPicker(Box::new(model)),
            &theme,
            40,
            crate::i18n::Locale::Zh,
        );
        let lane = lines
            .iter()
            .position(|line| {
                line.spans.iter().any(|span| {
                    span.content.as_ref() == crate::i18n::Locale::Zh.text().picker_search
                })
            })
            .expect("the search lane");
        assert_eq!(cursor, Some((lane, prefix_w + 1)), "between a and b");
    }

    /// A query longer than the card stays on one row, keeps its caret on
    /// screen, and never overflows.
    #[test]
    fn a_long_search_query_stays_on_one_row_with_its_caret_on_screen() {
        let theme = Theme::default();
        let width = 40;
        let (_, lines, cursor) = content_lines(
            &searchable_picker(&"很长的搜索词".repeat(20)),
            &theme,
            width,
            crate::i18n::Locale::Zh,
        );
        for line in &lines {
            assert!(
                line.width() <= width,
                "a row fits the card: {:?}",
                line.to_string()
            );
        }
        let (row, col) = cursor.expect("the search box always has a caret");
        let lane = lines
            .iter()
            .position(|line| {
                line.spans.iter().any(|span| {
                    span.content.as_ref() == crate::i18n::Locale::Zh.text().picker_search
                })
            })
            .expect("the search lane");
        assert_eq!(row, lane, "the query is one row: {lines:?}");
        assert!(col < width, "the caret stays on the card: col {col}");
    }

    /// The search box is an editor surface like the others: its own plane, so
    /// "where do I type" is answered before the query is read.
    #[test]
    fn a_search_box_is_an_input_surface() {
        let theme = Theme::default();
        let (_, lines, _) = content_lines(
            &searchable_picker("glm"),
            &theme,
            40,
            crate::i18n::Locale::Zh,
        );
        let lane = lines
            .iter()
            .find(|line| {
                line.spans.iter().any(|span| {
                    span.content.as_ref() == crate::i18n::Locale::Zh.text().picker_search
                })
            })
            .expect("the search lane");
        assert!(
            lane.spans
                .iter()
                .any(|span| span.style.bg == Some(theme.surface.input)),
            "the query sits on the input surface: {lane:?}"
        );
        let painted: usize = lane
            .spans
            .iter()
            .map(|span| UnicodeWidthStr::width(span.content.as_ref()))
            .sum();
        assert_eq!(painted, 40, "the lane runs to the edge of the card");
        // A picker without a query has no lane at all.
        let (_, lines, _) = content_lines(&mode_picker(), &theme, 40, crate::i18n::Locale::Zh);
        assert!(
            !lines.iter().any(|line| line
                .spans
                .iter()
                .any(|span| span.style.bg == Some(theme.surface.input))),
            "a list with no query paints no editor surface"
        );
    }
}
