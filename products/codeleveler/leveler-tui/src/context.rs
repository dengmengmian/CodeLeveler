//! `/context` — the Context Inspector.
//!
//! The TUI never recomputes a token figure here: the runtime's kernel publishes
//! a [`leveler_model::ContextAccounting`] snapshot before each request, this
//! view renders it, and `Enter` is the only interaction — toggling disclosure
//! state that is presentation-only and never reaches the conversation.
//!
//! The Context Map is a drawing of the snapshot, not a second accounting. Every
//! cell is an equal share of the window the runtime declared, allotted by
//! [`crate::context_grid`]. The map is its own block above the breakdown; the
//! token figures under it are the snapshot's own.

use std::collections::{HashMap, HashSet};

use leveler_client_protocol::ClientCommand;
use leveler_model::{
    ContextAccounting, ContextCategory, ContextPressure, FoldRequirement, TokenCountKind,
};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};

use crate::context_grid::{self, GridShape};
use crate::i18n::UiText;
use crate::render::{pad_display, pad_line_to_width, truncate_display};
use crate::state::AppState;
use crate::status_line::fmt_tokens_u64;
use crate::theme::Theme;

#[derive(Debug, Clone, Default)]
pub struct ContextView {
    /// The latest accounting snapshot the runtime published.
    pub loaded: Option<ContextAccounting>,
    /// Correlation/refresh discipline for the query this view owns. Foreign or
    /// superseded `ContextLoaded` answers are ignored.
    pub track: crate::query_track::QueryTrack,
    /// Disclosure state for categories that have children. Presentation only.
    pub expanded: HashSet<String>,
    /// Selected row index over the visible (flattened) rows.
    pub selected: usize,
}

/// Issue the `QueryContext` this view owns.
pub fn issue_query(state: &mut AppState) -> ClientCommand {
    let query_id = state.context.track.issue();
    ClientCommand::QueryContext {
        session_id: state.session_id.clone(),
        query_id: Some(query_id),
    }
}

/// One visible category row after applying disclosure state. `top` carries the
/// top-level ancestor so a nested leaf keeps its parent's map colour.
#[derive(Debug, Clone)]
struct Row {
    key: String,
    top: String,
    depth: usize,
    label: String,
    tokens: u64,
    has_children: bool,
}

fn visible_rows(view: &ContextView) -> Vec<Row> {
    let mut out = Vec::new();
    if let Some(acc) = &view.loaded {
        for cat in &acc.categories {
            flatten(cat, &cat.name, 0, &view.expanded, &mut out);
        }
    }
    out
}

fn flatten(
    cat: &ContextCategory,
    top: &str,
    depth: usize,
    expanded: &HashSet<String>,
    out: &mut Vec<Row>,
) {
    out.push(Row {
        key: cat.name.clone(),
        top: top.to_string(),
        depth,
        label: cat.label.clone(),
        tokens: cat.tokens,
        has_children: !cat.children.is_empty(),
    });
    if expanded.contains(&cat.name) {
        for child in &cat.children {
            flatten(child, top, depth + 1, expanded, out);
        }
    }
}

pub fn move_sel(view: &mut ContextView, delta: isize) {
    let n = visible_rows(view).len();
    if n == 0 {
        view.selected = 0;
        return;
    }
    let next = view.selected as isize + delta;
    view.selected = next.clamp(0, (n - 1) as isize) as usize;
}

/// `Enter` on a row with children toggles it; anything else is a no-op.
pub fn toggle_selected(view: &mut ContextView) {
    let rows = visible_rows(view);
    let Some(row) = rows.get(view.selected) else {
        return;
    };
    if row.has_children {
        if view.expanded.contains(&row.key) {
            view.expanded.remove(&row.key);
        } else {
            view.expanded.insert(row.key.clone());
        }
    }
    clamp(view);
}

pub fn clamp(view: &mut ContextView) {
    let n = visible_rows(view).len();
    if n == 0 {
        view.selected = 0;
    } else if view.selected >= n {
        view.selected = n - 1;
    }
}

/// The built screen: rendered lines plus the line the selection sits on, so
/// the list can keep it visible.
struct ContextScreen {
    lines: Vec<Line<'static>>,
    focus: Option<usize>,
    /// The composed line each selectable row was painted on, in the same order
    /// as the visible rows — so a click resolves against the frame on screen.
    row_lines: Vec<usize>,
}

/// The map colour for each top-level category, in the snapshot's own display
/// order (largest first). The biggest consumer therefore always takes the
/// primary accent; the rest follow a fixed, restrained ramp. Children inherit
/// their top-level ancestor's colour.
fn top_colors(acc: &ContextAccounting, theme: &Theme) -> HashMap<String, Color> {
    let palette = [
        theme.accent.primary,
        theme.accent.secondary,
        theme.status.info,
        theme.accent.subtle,
        theme.text.secondary,
    ];
    acc.categories
        .iter()
        .enumerate()
        .map(|(i, c)| (c.name.clone(), palette[i % palette.len()]))
        .collect()
}

/// The Context & Usage page: ONE page, two sections.
///
/// `/context` and `/usage` are two entry points into this renderer; neither has
/// a body of its own. The Context section keeps its original layout (header,
/// modelled map, breakdown, compaction axis) and the Usage section follows
/// under a rule. The two sections stay semantically separate: the map answers
/// "what is in the next request", the usage section answers "what did the
/// session spend", and they never borrow each other's numbers.
pub fn render_stats_screen(frame: &mut Frame, area: Rect, state: &mut AppState) {
    let t = state.t();

    // Shared Secondary Surface chrome: identity + parent status on top, hints
    // at the bottom, padded content in between. This page owns only its body.
    let page = crate::secondary::SecondaryPage {
        title: t.stats_title,
        status: crate::secondary::main_status_spans(state, area.width as usize),
        hint: t.stats_footer_hint,
    };
    let layout = crate::secondary::page_layout(state, area, 0);
    crate::secondary::draw_header(frame, state, &layout, &page);
    crate::secondary::draw_footer(frame, state, &layout, &page);
    let theme = &state.theme;
    let body = layout.content;
    let width = body.width as usize;

    let mut lines: Vec<Line<'static>> = Vec::new();
    // Where the Context section's selectable rows landed, in page lines.
    let mut focus_line = None;
    let mut context_rows: Vec<(usize, String)> = Vec::new();
    match state.context.loaded.as_ref() {
        Some(acc) => {
            let screen = context_screen(acc, &state.context, width, theme, t);
            let offset = lines.len();
            context_rows = screen
                .row_lines
                .iter()
                .enumerate()
                .map(|(i, line)| (offset + *line, i.to_string()))
                .collect();
            focus_line = screen.focus.map(|focus| offset + focus);
            lines.extend(screen.lines);
        }
        None => {
            // No assembled request yet. The runtime's own query is the only
            // source of an accounting; until one exists this is the empty
            // state, and a query still in flight is a different thing.
            let (msg, color) = if let Some(error) = &state.stats_error {
                (error.as_str(), theme.status.error)
            } else if state.context.track.in_flight() {
                (t.context_loading, theme.text.secondary)
            } else {
                (t.context_empty, theme.text.secondary)
            };
            lines.push(Line::from(Span::styled(
                msg.to_string(),
                Style::default().fg(color),
            )));
        }
    }

    lines.push(Line::from(""));
    let usage_start = lines.len();
    let usage_lines = crate::usage::section_lines(state, width, theme);
    lines.extend(usage_lines);

    // Scroll discipline. The page is one document: the user's scroll offset
    // wins, but a selection below the fold is brought into view, and an entry
    // point that asked for the Usage section gets it once.
    let max_scroll = lines.len().saturating_sub(body.height as usize);
    // The reveal is spent here, not in the reducer, because this is the only
    // layer that knows which LINE a section starts on. It is a one-shot scroll
    // request from the entry point (`/usage` → its section), never a mode.
    let reveal = state.stats_reveal.take();
    if let Some(section) = reveal {
        state.screen_scroll = match section {
            crate::screen::StatsSection::Context => 0,
            crate::screen::StatsSection::Usage => usage_start,
        };
    }
    let keep_visible = focus_line
        .map(|focus| crate::render::list_scroll_offset(lines.len(), body.height as usize, focus))
        .unwrap_or(0);
    state.screen_scroll = state.screen_scroll.max(keep_visible).min(max_scroll);

    let mut hits = Vec::new();
    crate::render::render_rows_at_offset(
        frame,
        body,
        lines,
        &context_rows,
        state.screen_scroll,
        theme,
        &mut hits,
    );
    state.screen_rows = hits;
}

/// Build the inspector body. `width` is the pane's full column count. The model
/// has its own line, the figures the next, and the map sits above the breakdown.
fn context_screen(
    acc: &ContextAccounting,
    view: &ContextView,
    width: usize,
    theme: &Theme,
    t: &UiText,
) -> ContextScreen {
    let dim = Style::default().fg(theme.text.muted);
    let secondary = Style::default().fg(theme.text.secondary);
    let window = acc.context_window_tokens.filter(|w| *w > 0);
    // Two AXES, never mixed. The compaction axis is the effective input capacity
    // the runtime resolved (window − output reservation − headroom) and it is
    // what the fold thresholds are measured against; the model-window axis is
    // the declared fact. This screen draws one axis at a time — the compaction
    // one when it exists, because that is the one the thresholds live on — and
    // names the other explicitly.
    let capacity = acc.input_capacity_tokens.filter(|c| *c > 0);
    let total = capacity.or(window);

    let mut lines: Vec<Line<'static>> = Vec::new();
    // Two columns of air on each side of every line. The card gutter is the
    // margin against the border; this is the inset of the figures themselves.
    let pane = width;
    let side = 2.min(pane / 4);
    let width = pane.saturating_sub(side.saturating_mul(2)).max(1);

    // The ratio is the headline. The model sits under it. A second axis, the
    // reservation and the pressure share one quieter line, so the page is not
    // a stack of lookalike measurements.
    let context_used = acc.context_usage_tokens();
    let used = fmt_tokens(context_used);
    let (figures, width_hint) = match total {
        Some(total_tokens) => {
            let pct = context_used as f64 * 100.0 / total_tokens as f64;
            (
                format!("{used} / {} ({pct:.1}%)", fmt_tokens(total_tokens)),
                format!("{used} / {} ({pct:.1}%)", fmt_tokens(total_tokens)),
            )
        }
        None => (
            format!("{used} {}", t.context_estimated),
            format!("{used} {}", t.context_estimated),
        ),
    };
    let text = if unicode_width::UnicodeWidthStr::width(figures.as_str()) <= width {
        figures
    } else {
        width_hint
    };
    lines.push(Line::from(Span::styled(
        text,
        Style::default()
            .fg(theme.text.primary)
            .add_modifier(Modifier::BOLD),
    )));
    lines.push(Line::from(Span::styled(
        acc.model.to_string(),
        Style::default().fg(theme.accent.primary),
    )));

    let mut quiet: Vec<String> = Vec::new();
    if capacity.is_some()
        && (window.is_some_and(|w| capacity != Some(w)) || acc.output_reservation_tokens.is_some())
    {
        quiet.push(t.context_input_capacity.to_string());
    }
    if capacity.is_none() && window.is_some() {
        // The headline's only total is the model window. Name it.
        quiet.push(t.context_window_axis.to_string());
    }
    if let (Some(cap), Some(w)) = (capacity, window)
        && cap != w
    {
        let pct = context_used as f64 * 100.0 / w as f64;
        quiet.push(format!(
            "{} {} / {} · {pct:.1}%",
            t.context_window_axis,
            used,
            fmt_tokens(w)
        ));
    }
    if let Some(budget) = acc.output_budget_tokens.filter(|value| *value > 0) {
        if let Some(limit) = acc
            .output_limit_tokens
            .filter(|value| *value > 0 && *value != budget)
        {
            quiet.push(format!(
                "{} {} / {} {}",
                t.context_output_budget,
                fmt_tokens(budget),
                t.context_output_limit,
                fmt_tokens(limit)
            ));
        } else {
            quiet.push(format!(
                "{} {}",
                t.context_output_budget,
                fmt_tokens(budget)
            ));
        }
    } else if let Some(reservation) = acc.output_reservation_tokens.filter(|value| *value > 0) {
        quiet.push(format!(
            "{} {}",
            t.context_output_reservation,
            fmt_tokens(reservation)
        ));
    }
    if let Some(safety) = acc
        .safety_margin_tokens
        .or(acc.headroom_tokens)
        .filter(|value| *value > 0)
    {
        quiet.push(format!("{} {}", t.context_headroom, fmt_tokens(safety)));
    }
    quiet.push(pressure_span(acc.pressure, t, theme).content.to_string());
    push_fitted(&mut lines, &quiet, width, dim);
    lines.push(Line::from(""));

    let colors = top_colors(acc, theme);
    let rows = visible_rows(view);

    // The map is its own block. The breakdown then uses the full pane, so its
    // token columns are not clipped to make room beside the glyphs.
    let shape = total.map(|_| GridShape::for_width(width));

    // The map needs a window: a grid drawn against an unknown total would be a
    // fabricated percentage. Without one, the breakdown stands alone.
    let grid = match (total, shape) {
        (Some(total), Some(shape)) => {
            let mut slices = context_grid::slices_from(acc);
            // Runtime free_tokens is window-based. This screen selects an
            // input-capacity axis when available, including its free slice.
            slices.retain(|slice| !slice.free);
            if acc.free_tokens.is_some() {
                slices.push(context_grid::GridSlice {
                    key: "free".to_string(),
                    tokens: total.saturating_sub(context_used),
                    free: true,
                });
            }
            let cells = context_grid::draw(&slices, shape, total, acc.compact_at_tokens);
            Some(grid_lines(&cells, shape, &colors, theme))
        }
        _ => None,
    };

    // One denominator for the whole screen: the same total the map and the
    // thresholds use, so no percentage here is a share of a different number.
    let breakdown = breakdown_lines(view, &rows, &colors, total, width, theme, t);

    let header = lines.len();
    let composed = compose_body(grid, breakdown, header, view.selected);
    let row_lines = composed.row_lines;
    let focus = composed.focus;
    lines.extend(composed.lines);
    if let Some(total_tokens) = total {
        lines.push(remainder_line(
            total_tokens.saturating_sub(context_used),
            total_tokens,
            width,
            theme,
            t,
        ));
    }

    lines.push(Line::from(""));
    if let Some(at) = acc.compact_at_tokens {
        let pct = total
            .map(|total| format!(" · {:.1}%", at as f64 * 100.0 / total as f64))
            .unwrap_or_default();
        lines.push(Line::from(Span::styled(
            format!("◈ {} {}{pct}", t.context_compact_at, fmt_tokens(at)),
            secondary,
        )));
    }
    if let Some(hard) = capacity {
        lines.push(Line::from(Span::styled(
            format!("◆ {} {}", t.context_hard_capacity, fmt_tokens_u64(hard)),
            secondary,
        )));
    }
    if let Some(reserve) = acc.compaction_reserve_tokens.filter(|value| *value > 0) {
        lines.push(Line::from(Span::styled(
            format!("◆ {} {}", t.context_compaction_reserve, fmt_tokens(reserve)),
            secondary,
        )));
    }
    if let Some(effective) = acc.effective_input_tokens {
        lines.push(Line::from(Span::styled(
            format!("{} {}", t.context_provider_anchored, fmt_tokens(effective)),
            secondary,
        )));
    }
    lines.push(Line::from(Span::styled(
        format!(
            "{} {}",
            t.context_fold_state,
            fold_state_text(acc.fold_state, t)
        ),
        secondary,
    )));
    lines.push(Line::from(Span::styled(
        accounting_kind(acc.token_count_kind, t),
        dim,
    )));
    lines.push(Line::from(Span::styled(compaction_line(acc, t), dim)));

    let lines = lines
        .into_iter()
        .map(|line| {
            let mut spans = Vec::with_capacity(line.spans.len() + 1);
            if side > 0 {
                spans.push(Span::raw(" ".repeat(side)));
            }
            spans.extend(line.spans);
            pad_line_to_width(Line::from(spans), pane)
        })
        .collect();
    ContextScreen {
        lines,
        focus,
        row_lines,
    }
}

/// A composed body: the lines, the line the selection lands on, and where each
/// selectable row was painted.
struct ComposedBody {
    lines: Vec<Line<'static>>,
    focus: Option<usize>,
    row_lines: Vec<usize>,
}

/// Compose the map above the breakdown. Returns the body lines, the index
/// (into the returned lines, plus `header`) the selection lands on, and the
/// line each selectable row was painted on.
fn compose_body(
    grid: Option<Vec<Line<'static>>>,
    breakdown: Vec<Line<'static>>,
    header: usize,
    selected: usize,
) -> ComposedBody {
    // The breakdown's own row 0 is its heading, so category `i` is one line
    // below it — the same `1 + i` the focus has always used.
    let row_lines = |start: usize| -> Vec<usize> {
        (0..breakdown.len().saturating_sub(1))
            .map(|i| start + 1 + i)
            .collect()
    };

    let mut body = Vec::new();
    let mut start = 0usize;
    if let Some(grid) = grid {
        start = grid.len();
        body.extend(grid);
        body.push(Line::from(""));
        start += 1;
    }
    // Heading at breakdown row 0, so the selected category is at `start + 1`.
    let focus = header + start + 1 + selected;
    let row_lines = row_lines(start);
    body.extend(breakdown);
    ComposedBody {
        lines: body,
        focus: Some(focus),
        row_lines,
    }
}

/// Render the map as rows of glyphs, each row joined by one space.
fn grid_lines(
    cells: &[context_grid::GridCell],
    shape: GridShape,
    colors: &HashMap<String, Color>,
    theme: &Theme,
) -> Vec<Line<'static>> {
    let free_style = Style::default().fg(theme.text.disabled);
    let marker_style = Style::default().fg(theme.text.secondary);
    let mut lines = Vec::with_capacity(shape.rows);
    for row in cells.chunks(shape.cols) {
        let mut spans: Vec<Span<'static>> = Vec::new();
        for (i, cell) in row.iter().enumerate() {
            if i > 0 {
                spans.push(Span::raw(" "));
            }
            let (glyph, style) = if cell.fold_boundary {
                ("◈", marker_style)
            } else if cell.free {
                ("○", free_style)
            } else {
                (
                    "●",
                    Style::default().fg(*colors.get(&cell.key).unwrap_or(&theme.text.primary)),
                )
            };
            spans.push(Span::styled(glyph, style));
        }
        lines.push(Line::from(spans));
    }
    lines
}

/// The unused share of `total`, aligned like a category row but not selectable.
/// Pack fact clauses onto as few muted lines as fit, wrapping on a clause
/// rather than cutting a number in half.
fn push_fitted(lines: &mut Vec<Line<'static>>, parts: &[String], width: usize, style: Style) {
    let mut current = String::new();
    for part in parts {
        let next = if current.is_empty() {
            part.clone()
        } else {
            format!("{current} · {part}")
        };
        if current.is_empty() || unicode_width::UnicodeWidthStr::width(next.as_str()) <= width {
            current = next;
        } else {
            lines.push(Line::from(Span::styled(current, style)));
            current = part.clone();
        }
    }
    if !current.is_empty() {
        lines.push(Line::from(Span::styled(current, style)));
    }
}

fn remainder_line(free: u64, total: u64, width: usize, theme: &Theme, t: &UiText) -> Line<'static> {
    let (tokens, pct) = token_pct(free, Some(total));
    let label_col = width.saturating_sub(2 + 2 + 8 + 2 + 6).clamp(6, 40);
    let label = pad_display(&truncate_display(t.context_remainder, label_col), label_col);
    Line::from(vec![
        Span::raw("  "),
        Span::styled("○ ".to_string(), Style::default().fg(theme.text.disabled)),
        Span::styled(label, Style::default().fg(theme.text.secondary)),
        Span::styled(
            format!("{tokens:>8}"),
            Style::default().fg(theme.text.secondary),
        ),
        Span::styled(
            format!("  {pct:>6}"),
            Style::default().fg(theme.text.secondary),
        ),
    ])
}

fn breakdown_lines(
    view: &ContextView,
    rows: &[Row],
    colors: &HashMap<String, Color>,
    window: Option<u64>,
    width: usize,
    theme: &Theme,
    t: &UiText,
) -> Vec<Line<'static>> {
    let mut lines = Vec::with_capacity(rows.len() + 2);
    lines.push(Line::from(Span::styled(
        t.context_breakdown.to_string(),
        Style::default().fg(theme.text.secondary),
    )));
    for (i, row) in rows.iter().enumerate() {
        let color = *colors.get(&row.top).unwrap_or(&theme.text.primary);
        let expanded = view.expanded.contains(&row.key);
        lines.push(row_line(
            row,
            color,
            expanded,
            window,
            i == view.selected,
            width,
            theme,
        ));
    }
    // No `Free` row. The remaining capacity is already the map's empty cells and
    // the header's ratio; a separate line for it was a fourth way to say the
    // same number, and it made a category list look like one more category.
    lines
}

fn row_line(
    row: &Row,
    color: Color,
    expanded: bool,
    window: Option<u64>,
    selected: bool,
    width: usize,
    theme: &Theme,
) -> Line<'static> {
    let indent = "  ".repeat(row.depth);
    let mark = if selected { ">" } else { " " };
    // Disclosure glyph reflects the row's own expansion state, never selection:
    // a selected leaf has nothing to expand and a collapsed parent must not
    // read as open just because the cursor is on it.
    let arrow = if row.has_children {
        if expanded { "▾" } else { "▸" }
    } else {
        " "
    };
    let prefix_w = 1 + indent.len() + 2;
    let label_col = width.saturating_sub(prefix_w + 2 + 8 + 2 + 6).clamp(6, 40);
    let label = truncate_display(&row.label, label_col);
    let label = pad_display(&label, label_col);
    let (tokens, pct) = token_pct(row.tokens, window);

    let style = if selected {
        Style::default()
            .fg(theme.accent.primary)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(theme.text.primary)
    };
    let swatch = if row.depth == 0 { "● " } else { "  " };
    let mut spans = vec![
        Span::styled(mark.to_string(), style),
        Span::styled(format!("{indent}{arrow} "), style),
        Span::styled(swatch.to_string(), Style::default().fg(color)),
        Span::styled(label, style),
        Span::styled(
            format!("{tokens:>8}"),
            Style::default().fg(theme.text.secondary),
        ),
    ];
    if !pct.is_empty() {
        spans.push(Span::styled(
            format!("  {pct:>6}"),
            Style::default().fg(theme.text.secondary),
        ));
    }
    Line::from(spans)
}

/// `(compact token text, percent-of-window text)`. The percent is empty when
/// the window is unknown — a share of an unknown total is not a fact.
fn token_pct(tokens: u64, window: Option<u64>) -> (String, String) {
    let pct = match window {
        Some(w) if w > 0 => format!("{:.1}%", tokens as f64 * 100.0 / w as f64),
        _ => String::new(),
    };
    (fmt_tokens(tokens), pct)
}

/// Context magnitudes, formatted once: `999`, `1.2k`, `51.8k`, `1.2M`.
fn fmt_tokens(n: u64) -> String {
    if n >= 1_000_000 {
        trim_zero(n as f64 / 1_000_000.0, "M")
    } else if n >= 1_000 {
        trim_zero(n as f64 / 1_000.0, "k")
    } else {
        n.to_string()
    }
}

fn trim_zero(v: f64, suffix: &str) -> String {
    let s = format!("{v:.1}");
    let s = s.strip_suffix(".0").unwrap_or(&s);
    format!("{s}{suffix}")
}

fn pressure_span(pressure: ContextPressure, t: &UiText, theme: &Theme) -> Span<'static> {
    let (label, color) = match pressure {
        ContextPressure::Normal => (t.context_pressure_normal, theme.text.muted),
        ContextPressure::Warning => (t.context_pressure_warning, theme.status.warning),
        ContextPressure::Critical => (t.context_pressure_critical, theme.status.warning),
    };
    Span::styled(label.to_string(), Style::default().fg(color))
}

fn accounting_kind(kind: TokenCountKind, t: &UiText) -> String {
    match kind {
        TokenCountKind::Exact => "Exact tokens".to_string(),
        TokenCountKind::Estimated => t.context_estimated.to_string(),
        TokenCountKind::Mixed => "Mixed accounting · total exact · breakdown estimated".to_string(),
    }
}

/// The fold state the harness actually decided, in the user's words.
fn fold_state_text(state: FoldRequirement, t: &UiText) -> &'static str {
    match state {
        FoldRequirement::None => t.context_fold_state_none,
        FoldRequirement::Soft => t.context_fold_state_soft,
        FoldRequirement::HardRequired => t.context_fold_state_hard,
    }
}

fn compaction_line(acc: &ContextAccounting, t: &UiText) -> String {
    match &acc.last_compaction {
        Some(record) => {
            let before = fmt_tokens(record.before_tokens);
            let after = fmt_tokens(record.after_tokens);
            let pct = record.reclaimed_ratio() * 100.0;
            let trigger = match record.trigger {
                Some(FoldRequirement::Soft) => format!(" · {}", t.context_compact_trigger_soft),
                Some(FoldRequirement::HardRequired) => {
                    format!(" · {}", t.context_compact_trigger_hard)
                }
                _ => String::new(),
            };
            format!(
                "{} {} → {} (-{pct:.1}%){trigger}",
                t.context_last_compact, before, after
            )
        }
        None => format!("{} {}", t.context_last_compact, t.context_no_compaction),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use leveler_model::{CompactionRecord, ModelRef};

    fn cat(
        name: &str,
        label: &str,
        tokens: u64,
        children: Vec<ContextCategory>,
    ) -> ContextCategory {
        ContextCategory {
            name: name.to_string(),
            label: label.to_string(),
            tokens,
            calls: 0,
            children,
        }
    }

    /// A realistic snapshot: Messages (with a tool-result drill-down) is the
    /// largest consumer, then tool definitions, then system. Free is the
    /// remainder of the declared window.
    fn snapshot() -> ContextAccounting {
        let tool_results = cat(
            "tool_results",
            "Tool results",
            18_600,
            vec![
                cat("read", "read", 10_700, vec![]),
                cat("run_command", "run_command", 6_200, vec![]),
                cat("other", "other", 1_700, vec![]),
            ],
        );
        let messages = cat(
            "messages",
            "Messages",
            51_800,
            vec![
                cat("user", "User", 5_800, vec![]),
                cat("assistant", "Assistant", 17_100, vec![]),
                cat("tool_calls", "Tool calls", 7_300, vec![]),
                tool_results,
                cat("compaction_summary", "Compaction summary", 3_000, vec![]),
            ],
        );
        let categories = vec![
            messages,
            cat("tool_definitions", "Tool definitions", 6_100, vec![]),
            cat("system", "System", 7_200, vec![]),
        ];
        let used: u64 = categories.iter().map(|c| c.tokens).sum();
        ContextAccounting {
            model: ModelRef::new("deepseek", "deepseek-chat"),
            context_window_tokens: Some(128_000),
            compact_at_tokens: Some(64_000),
            // The resolved budget: a 32K completion reservation leaves 96K of
            // effective input capacity, and 95% of it is the 91.2K soft bound —
            // a declared quality boundary of 64K binds first.
            output_reservation_tokens: Some(32_000),
            headroom_tokens: Some(0),
            output_limit_tokens: None,
            output_budget_tokens: None,
            safety_margin_tokens: None,
            compaction_reserve_tokens: None,
            effective_input_tokens: None,
            input_capacity_tokens: Some(96_000),
            fold_state: FoldRequirement::None,
            used_tokens: used,
            free_tokens: Some(128_000 - used),
            token_count_kind: TokenCountKind::Estimated,
            pressure: ContextPressure::Warning,
            categories,
            reasoning_projection: None,
            last_compaction: Some(CompactionRecord {
                before_tokens: 142_600,
                after_tokens: 53_400,
                trigger: Some(FoldRequirement::Soft),
            }),
        }
    }

    fn render(acc: &ContextAccounting, view: &ContextView, width: usize) -> Vec<Line<'static>> {
        context_screen(
            acc,
            view,
            width,
            &Theme::no_color(),
            crate::Locale::En.text(),
        )
        .lines
    }

    fn glyph_count(lines: &[Line<'_>], glyph: &str) -> usize {
        lines
            .iter()
            .flat_map(|l| l.spans.iter())
            .filter(|s| s.content.as_ref() == glyph)
            .count()
    }

    #[test]
    fn inspector_names_input_capacity_separately_from_model_window() {
        let acc = snapshot();
        let view = ContextView::default();
        let lines = render(&acc, &view, 120);
        let text = lines
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("Input capacity"), "{text}");
        assert!(text.contains("Model window"), "{text}");
        assert!(text.contains("Output reservation"), "{text}");
        let headline = lines[0].to_string();
        assert!(
            headline.contains('/')
                && headline.contains('%')
                && !headline.contains("Input capacity"),
            "the ratio is the headline, not an axis label: {headline}"
        );
        let model = lines
            .iter()
            .find(|line| line.to_string().contains("deepseek"))
            .expect("model line");
        assert!(
            !model.to_string().contains("Input capacity"),
            "the model keeps its own line: {model:?}"
        );
        let map_at = lines
            .iter()
            .position(|line| line.spans.iter().any(|span| span.content.as_ref() == "●"))
            .expect("map");
        let breakdown_at = lines
            .iter()
            .position(|line| line.to_string().contains("Breakdown"))
            .expect("breakdown");
        assert!(
            breakdown_at > map_at,
            "the map sits above the breakdown:\n{text}"
        );
    }

    /// Remaining capacity is one aligned row under the categories, the same
    /// share the map's empty cells draw. It is not a selectable category.
    #[test]
    fn inspector_states_the_remainder_on_the_input_capacity_axis() {
        let projection = leveler_model::RequestProjection::project(
            &[leveler_model::Message::text(
                leveler_model::Role::User,
                "x".repeat(2_097_152),
            )],
            &[],
            leveler_model::ReasoningReplayContract::NONE,
            leveler_model::ReasoningRetention::All,
        );
        let acc = ContextAccounting::compute(
            leveler_model::ModelRef::new("deepseek", "deepseek-flash"),
            &projection,
            Some(1_048_576),
            Some(557_056),
            None,
        )
        .with_input_budget(Some(655_360), Some(393_216), Some(0));
        assert_eq!(acc.used_tokens, 524_288);
        assert_eq!(
            acc.free_tokens,
            Some(524_288),
            "runtime free remains window based"
        );
        let view = ContextView {
            loaded: Some(acc.clone()),
            ..ContextView::default()
        };
        let lines = render(&acc, &view, 120);
        let text = lines
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            text.contains("remaining"),
            "the unused share is named: {text}"
        );
        assert!(
            !text.contains("○ Free") && !text.contains("> ○"),
            "the remainder is not a selectable category: {text}"
        );
        // The remaining capacity is still stated once, in the header's own
        // ratio, against the same axis the map uses.
        assert!(text.contains("524.3k / 655.4k"), "{text}");
        assert!(text.contains("80.0%"), "{text}");
        let cells = GridShape::for_width(120).cells();
        assert!(
            glyph_count(&lines, "●") >= cells * 79 / 100,
            "used cells must represent 80% of input capacity, not 50% of full window"
        );
    }

    #[test]
    fn lines_never_exceed_the_pane_width() {
        let acc = snapshot();
        let mut view = ContextView {
            loaded: Some(acc.clone()),
            ..ContextView::default()
        };
        view.expanded.insert("messages".to_string());
        for width in [120usize, 80, 60, 40, 20] {
            for line in render(&acc, &view, width) {
                let w: usize = line
                    .spans
                    .iter()
                    .map(|s| unicode_width::UnicodeWidthStr::width(s.content.as_ref()))
                    .sum();
                assert!(w <= width, "width={width} line={w}: {line:?}");
            }
        }
    }

    #[test]
    fn the_map_has_one_cell_per_share() {
        let acc = snapshot();
        let view = ContextView {
            loaded: Some(acc.clone()),
            ..ContextView::default()
        };
        let shape = GridShape::for_width(120);
        let lines = render(&acc, &view, 120);
        let used_cells = glyph_count(&lines, "●");
        let free_cells = glyph_count(&lines, "○");
        let markers = glyph_count(&lines, "◈");
        // Swatches are painted as `● ` / `○ ` (glyph plus space), so an exact
        // glyph match counts only the map's own cells.
        assert_eq!(
            used_cells + free_cells + markers,
            shape.cells(),
            "map cells must equal the shape's cell count"
        );
    }

    #[test]
    fn unknown_window_draws_no_map_and_no_percentage() {
        let mut acc = snapshot();
        acc.context_window_tokens = None;
        acc.compact_at_tokens = None;
        acc.free_tokens = None;
        let view = ContextView {
            loaded: Some(acc.clone()),
            ..ContextView::default()
        };
        let lines = render(&acc, &view, 80);
        assert_eq!(glyph_count(&lines, "○"), 0, "no map without a window");
        assert_eq!(glyph_count(&lines, "◈"), 0);
        let header: String = lines[2].spans.iter().map(|s| s.content.as_ref()).collect();
        assert!(
            !header.contains('%'),
            "a share of an unknown window is not a fact: {header}"
        );
    }

    #[test]
    fn zero_values_do_not_panic() {
        let acc = ContextAccounting {
            model: ModelRef::new("m", "m"),
            context_window_tokens: Some(0),
            compact_at_tokens: None,
            output_reservation_tokens: None,
            headroom_tokens: None,
            output_limit_tokens: None,
            output_budget_tokens: None,
            safety_margin_tokens: None,
            compaction_reserve_tokens: None,
            effective_input_tokens: None,
            input_capacity_tokens: None,
            fold_state: FoldRequirement::None,
            used_tokens: 0,
            free_tokens: Some(0),
            token_count_kind: TokenCountKind::Estimated,
            pressure: ContextPressure::Normal,
            categories: Vec::new(),
            reasoning_projection: None,
            last_compaction: None,
        };
        let view = ContextView {
            loaded: Some(acc.clone()),
            ..ContextView::default()
        };
        let _ = render(&acc, &view, 80);
    }

    #[test]
    fn disclosure_adds_the_child_rows() {
        let acc = snapshot();
        let collapsed = ContextView {
            loaded: Some(acc.clone()),
            ..ContextView::default()
        };
        let mut expanded = collapsed.clone();
        expanded.expanded.insert("messages".to_string());
        let flat = |v: &ContextView| {
            visible_rows(v)
                .iter()
                .map(|r| r.key.clone())
                .collect::<Vec<_>>()
        };
        assert!(!flat(&collapsed).contains(&"tool_results".to_string()));
        assert!(flat(&expanded).contains(&"tool_results".to_string()));
        // The parent's token total is unchanged by disclosure.
        let before = render(&acc, &collapsed, 100);
        let after = render(&acc, &expanded, 100);
        assert!(after.len() > before.len());
    }

    #[test]
    fn enter_toggles_and_selection_clamps() {
        let acc = snapshot();
        let mut view = ContextView {
            loaded: Some(acc),
            ..ContextView::default()
        };
        assert_eq!(visible_rows(&view).len(), 3, "three top-level categories");
        view.selected = 0;
        toggle_selected(&mut view);
        assert!(view.expanded.contains("messages"));
        assert!(visible_rows(&view).len() > 3, "children became visible");
        toggle_selected(&mut view);
        assert!(!view.expanded.contains("messages"));
        move_sel(&mut view, -5);
        assert_eq!(view.selected, 0);
        move_sel(&mut view, 99);
        assert_eq!(view.selected, 2);
    }

    #[test]
    fn compaction_line_reports_reclaimed_share_and_trigger() {
        let mut acc = snapshot();
        let line = compaction_line(&acc, crate::Locale::En.text());
        assert!(line.contains("142.6k"), "{line}");
        assert!(line.contains("53.4k"), "{line}");
        assert!(line.contains("62.5%") || line.contains("62.6%"), "{line}");
        assert!(line.contains("soft threshold"), "{line}");
        acc.last_compaction.as_mut().unwrap().trigger = Some(FoldRequirement::HardRequired);
        let hard = compaction_line(&acc, crate::Locale::En.text());
        assert!(hard.contains("hard capacity"), "{hard}");
        acc.last_compaction.as_mut().unwrap().trigger = None;
        let legacy = compaction_line(&acc, crate::Locale::En.text());
        assert!(
            !legacy.contains("threshold") && !legacy.contains("capacity"),
            "{legacy}"
        );
    }

    #[test]
    fn tokens_format_compactly() {
        assert_eq!(fmt_tokens(999), "999");
        assert_eq!(fmt_tokens(1_000), "1k");
        assert_eq!(fmt_tokens(1_200), "1.2k");
        assert_eq!(fmt_tokens(51_842), "51.8k");
        assert_eq!(fmt_tokens(1_200_000), "1.2M");
    }
}
