//! Status and bottom-bar rendering with sparse chrome.
//!
//! Layout contract (matches the product screenshot target):
//!
//! - **Header** (1 line): branch · repo path (muted; identity only)
//! - **Notice** (1 line): the transient Notice Surface for user-action feedback
//!   (only when there is one; see `workbench::render_notice`)
//! - **Status** (1 line): live activity only (empty when idle)
//! - **Input border**: `{model} [(effort)] · permission · session`
//! - **Footer** (1 line): runtime context + local wall clock — `█░░░░░░░ 3%/1M · cache 42% · 22:22`
//!
//! Vertical breathing (workbench): blank above the input when status/queue/plan
//! chrome is visible; blank between input and the Context footer always.
//!
//! Shortcuts are not sticky chrome — discover via `/help` or `Ctrl+?`.

use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use unicode_width::UnicodeWidthStr;

use leveler_client_protocol::{FinalizationStage, RuntimeStatus};

use crate::state::AppState;
use crate::transcript::TranscriptItem;
use leveler_client_protocol::UiThinkingAccess;

const SPINNER: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

/// The shared spinner frame for live surfaces outside the status strip (the
/// shell live-activity row). One drumbeat, one source.
pub(crate) fn spinner_frame(tick: u64) -> &'static str {
    SPINNER[(tick as usize) % SPINNER.len()]
}

pub(crate) fn fmt_elapsed(secs: u64) -> String {
    if secs >= 60 {
        format!("{}m {:02}s", secs / 60, secs % 60)
    } else {
        format!("{secs}s")
    }
}

/// Local wall clock as `HH:MM`: 24-hour, no seconds, no date, no label.
///
/// The timezone is already baked into `time` by the caller; this only fixes
/// the presentation format so it can be tested without touching the clock.
pub(crate) fn fmt_clock(time: chrono::NaiveTime) -> String {
    time.format("%H:%M").to_string()
}

pub(crate) fn fmt_tokens(n: u32) -> String {
    fmt_tokens_u64(u64::from(n))
}

/// Exact token count with thousands separators. Settled usage is a `u64`; the
/// receipt and `/usage` must print every digit the ledger holds.
pub(crate) fn fmt_tokens_u64(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, ch) in s.chars().rev().enumerate() {
        if i > 0 && i % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out.chars().rev().collect()
}

/// One estimator for the whole product: the model crate's. A second formula
/// here (CJK/1.6 + other/4) reported a different number for the same text than
/// the estimate that drives compaction pressure, so the two could disagree in
/// front of the user.
fn estimate_tokens(text: &str) -> u32 {
    u32::try_from(leveler_model::estimate::estimate_text(text)).unwrap_or(u32::MAX)
}

/// Live output of the round currently streaming — visible answer text AND the
/// hidden reasoning.
///
/// Reasoning has to count. A measured round on a thinking model ran 95s and
/// produced 6738 output tokens of which only 45 characters were answer text:
/// ignoring reasoning here is what made a hard-working turn look frozen.
fn streaming_output_estimate(state: &AppState) -> Option<u32> {
    let visible = state
        .transcript
        .items()
        .iter()
        .rev()
        .find_map(|it| match it {
            TranscriptItem::Assistant(b) if !b.done => Some(b.text.as_str()),
            _ => None,
        })
        .map(estimate_tokens)
        .unwrap_or(0);
    let thinking = state
        .transcript
        .live_thought_text()
        .map(estimate_tokens)
        .unwrap_or(0);
    let total = visible.saturating_add(thinking);
    (total > 0).then_some(total)
}

/// Permission mode label and color role (localized chrome, e.g. status screens).
/// Stable English permission chip for the Input border (`ask` / `auto` / `full`).
///
/// These are the user-facing names of [`PermissionProfile`], not inferred
/// aliases. There is no standing `deny` profile.
pub(crate) fn permission_chip_label(state: &AppState) -> &'static str {
    // A legacy session is visibly marked: its tier name now means something
    // different from the same name under V2. Full is identical either way.
    if state.permission_contract == leveler_client_protocol::PermissionContract::V1 {
        return match state.mode_label.as_str() {
            "RequestApproval" => "ask·v1",
            "FullAccess" => "full",
            _ => "auto·v1",
        };
    }
    match state.mode_label.as_str() {
        "RequestApproval" => "ask",
        "FullAccess" => "full",
        _ => "auto",
    }
}

/// Strip `provider/` when the model name is unambiguous among `available`.
pub(crate) fn friendly_model_label(
    raw: &str,
    available: &[leveler_client_protocol::ModelRef],
) -> String {
    let Some(parsed) = leveler_client_protocol::ModelRef::parse(raw) else {
        return raw.to_string();
    };
    let collisions = available.iter().filter(|m| m.model == parsed.model).count();
    if collisions > 1 {
        raw.to_string()
    } else {
        parsed.model
    }
}

/// Input-border runtime summary: `{model} ({level}) · perm · collaboration`.
///
/// The level is CodeLeveler's own word for the session's Thinking Level
/// (`auto`, `max`). A provider's parameter never appears here: the
/// user reads the vocabulary they configured in, and a model whose thinking
/// cannot be controlled shows no level at all rather than one that is not in
/// use. Visual order stays model, effort, permission, collaboration. When
/// `max_width` is tight the drop order is the reverse of importance: the
/// untrusted marker, then effort, then the model (shortened, then omitted),
/// and only then collaboration, then permission. Context and key hints live
/// on the footer and must not outlast these two controls.
pub(crate) fn runtime_status_chip(state: &AppState, max_width: usize) -> String {
    if max_width == 0 {
        return String::new();
    }
    let model = {
        let label = friendly_model_label(&state.model_label, &state.available_models);
        // One model at a time: while the committed choice waits for the live
        // turn's next request boundary, the chip keeps showing that choice and
        // marks the wait instead of naming both models.
        if state.model_switch_waiting() {
            format!("{label}·{}", state.t().model_switch_waiting_marker)
        } else {
            label
        }
    };
    let effort = state.thinking.as_ref().and_then(|thinking| {
        (thinking.access == UiThinkingAccess::Adjustable)
            .then(|| format!("({})", thinking.effective))
    });
    let perm = permission_chip_label(state);
    let axis = state.collaboration.as_str();
    let untrusted = (!state.untrusted_config.is_empty()).then_some(state.t().untrusted_config_chip);

    let mut controls: Vec<&str> = Vec::new();
    if !perm.is_empty() {
        controls.push(perm);
    }
    if !axis.is_empty() {
        controls.push(axis);
    }
    while !controls.is_empty() && UnicodeWidthStr::width(controls.join(" · ").as_str()) > max_width
    {
        controls.pop();
    }

    let control_text = controls.join(" · ");
    let control_w = UnicodeWidthStr::width(control_text.as_str());
    let sep = if control_w > 0 { 3 } else { 0 };
    let leftover = max_width.saturating_sub(control_w).saturating_sub(sep);
    let identity = chip_identity(&model, effort.as_deref(), leftover);

    let mut parts: Vec<String> = Vec::new();
    if let Some(identity) = identity {
        parts.push(identity);
    }
    parts.extend(controls.into_iter().map(str::to_string));
    if let Some(untrusted) = untrusted {
        let mut with_untrusted = parts.clone();
        with_untrusted.push(untrusted.to_string());
        let chip = with_untrusted.join(" · ");
        if UnicodeWidthStr::width(chip.as_str()) <= max_width {
            return chip;
        }
    }
    parts.join(" · ")
}

/// Model and thinking level use only the columns the controls did not reserve.
/// A budget under two columns is empty rather than a lone ellipsis.
fn chip_identity(model: &str, effort: Option<&str>, budget: usize) -> Option<String> {
    if budget < 2 || model.is_empty() {
        return None;
    }
    if let Some(effort) = effort {
        let with_effort = format!("{model} {effort}");
        if UnicodeWidthStr::width(with_effort.as_str()) <= budget {
            return Some(with_effort);
        }
    }
    if UnicodeWidthStr::width(model) <= budget {
        return Some(model.to_string());
    }
    Some(crate::render::truncate_display(model, budget))
}

/// Both collaboration and permission still fit in a chip of `max_width`.
///
/// The footer uses the composer's trust budget. Context, cache and key hints
/// are secondary and stay hidden once either control has been dropped.
pub(crate) fn status_control_fields_fit(state: &AppState, max_width: usize) -> bool {
    let perm = permission_chip_label(state);
    let axis = state.collaboration.as_str();
    if perm.is_empty() || axis.is_empty() {
        return false;
    }
    let chip = runtime_status_chip(state, max_width);
    let parts: Vec<&str> = chip.split(" · ").collect();
    parts.contains(&perm) && parts.contains(&axis)
}

/// Compact magnitude for footer context: `41181 → 41k`, `1048576 → 1M`.
pub(crate) fn fmt_tokens_compact(n: u64) -> String {
    if n >= 1_000_000 {
        let whole = n / 1_000_000;
        let frac = (n % 1_000_000) / 100_000;
        if frac == 0 {
            format!("{whole}M")
        } else {
            format!("{whole}.{frac}M")
        }
    } else if n >= 10_000 {
        format!("{}k", n / 1_000)
    } else if n >= 1_000 {
        let whole = n / 1_000;
        let frac = (n % 1_000) / 100;
        if frac == 0 {
            format!("{whole}k")
        } else {
            format!("{whole}.{frac}k")
        }
    } else {
        n.to_string()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FooterContextAxis {
    /// Effective input capacity: the same denominator the fold thresholds use.
    Capacity,
    /// Declared model window, or provider usage when no snapshot exists.
    Window,
}

/// Project runtime input onto the compaction axis: projected input over the
/// effective input capacity the fold thresholds live on. The declared model
/// window is the fallback only when no capacity was resolved (or no snapshot
/// exists), and every caller names which denominator it is showing.
fn footer_context_usage(state: &AppState) -> Option<(u64, u64, u64, FooterContextAxis)> {
    if let Some(acc) = state.context.loaded.as_ref() {
        if acc.context_usage_tokens() == 0 {
            return None;
        }
        // A snapshot without a declared model window has no gauge: the window
        // is the fact the capacity was derived from, and inventing either is
        // how a stale denominator survives.
        let window = acc.context_window_tokens.filter(|n| *n > 0)?;
        if let Some(total) = acc.input_capacity_tokens.filter(|n| *n > 0) {
            let percent = acc.compaction_utilization_percent()?.min(100);
            return Some((
                acc.context_usage_tokens(),
                total,
                percent,
                FooterContextAxis::Capacity,
            ));
        }
        let percent = acc.window_utilization_percent()?.min(100);
        return Some((
            acc.context_usage_tokens(),
            window,
            percent,
            FooterContextAxis::Window,
        ));
    }
    // Without a snapshot the only honest numerator is the provider's own
    // reported prompt. Nothing here is estimated: the transcript is not a
    // projection of the next request, so a number derived from it would look
    // authoritative while understating real pressure.
    let total = u64::from(state.context_window());
    let used = u64::from(state.token_input);
    if used == 0 || total == 0 {
        return None;
    }
    Some((
        used,
        total,
        (used.saturating_mul(100) / total).min(100),
        FooterContextAxis::Window,
    ))
}

/// Compact context chip on the compaction axis. Hidden until usage and a
/// denominator are known; the denominator is named so the model window and the
/// effective input capacity cannot be mistaken for each other.
pub(crate) fn footer_ctx_chip(state: &AppState) -> Option<String> {
    let (_, total, percent, axis) = footer_context_usage(state)?;
    let label = match axis {
        FooterContextAxis::Capacity => state.t().footer_context_capacity,
        FooterContextAxis::Window => state.t().footer_context_window,
    };
    Some(format!("{percent}%/{} {label}", fmt_tokens_compact(total)))
}

/// Prefix-cache hit rate when the provider reported cached tokens.
///
/// `None` when there is nothing to show (no input or no cache hits).
pub(crate) fn footer_cache_chip(state: &AppState) -> Option<String> {
    let input = state.token_input;
    let cached = state.token_cached;
    if input == 0 || cached == 0 {
        return None;
    }
    let pct = (cached as u64 * 100 / input as u64).min(100);
    Some(state.t().footer_cache.replace("{}", &pct.to_string()))
}

/// One-row usage chips. The bar yields first, then cache, then capacity;
/// the clock's space is reserved by the workbench before passing this budget.
pub(crate) fn footer_usage_line(state: &AppState, max_width: usize) -> Option<Line<'static>> {
    let dim = Style::default().fg(state.theme.text.secondary);
    let mut spans = Vec::new();
    let ctx = footer_ctx_chip(state);
    let cache = footer_cache_chip(state);
    let mut text = [ctx.as_deref(), cache.as_deref()]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" · ");
    if let Some((used, total, pct, _)) = footer_context_usage(state) {
        const CELLS: usize = 8;
        if UnicodeWidthStr::width(text.as_str()) + CELLS < max_width {
            let filled = if used >= total {
                CELLS
            } else {
                used.saturating_mul(CELLS as u64).div_ceil(total) as usize
            };
            // The runtime's own pressure classification drives the color on
            // the compaction axis; the window-only fallback keeps percentage
            // bands because no fold threshold exists there.
            let color = match state.context.loaded.as_ref().map(|acc| acc.pressure) {
                Some(leveler_model::ContextPressure::Critical) => state.theme.status.error,
                Some(leveler_model::ContextPressure::Warning) => state.theme.status.warning,
                Some(leveler_model::ContextPressure::Normal) => state.theme.status.info,
                None => match pct {
                    90.. => state.theme.status.error,
                    70..=89 => state.theme.status.warning,
                    _ => state.theme.status.info,
                },
            };
            spans.push(Span::styled("█".repeat(filled), Style::default().fg(color)));
            spans.push(Span::styled(
                "░".repeat(CELLS - filled),
                Style::default().fg(state.theme.text.subtle),
            ));
            spans.push(Span::raw(" "));
        } else if UnicodeWidthStr::width(text.as_str()) > max_width {
            text = ctx.unwrap_or_default();
            if UnicodeWidthStr::width(text.as_str()) > max_width {
                // Keep the real percentage and its denominator; the axis name
                // is the first thing to yield on a narrow row.
                text = format!("{pct}%/{}", fmt_tokens_compact(total));
            }
            if UnicodeWidthStr::width(text.as_str()) > max_width {
                text = format!("{pct}%");
            }
        }
    }
    if text.is_empty() || UnicodeWidthStr::width(text.as_str()) > max_width {
        return None;
    }
    spans.push(Span::styled(text, dim));
    Some(Line::from(spans))
}

fn truncate_to_width(s: &str, width: usize) -> String {
    if width == 0 {
        return String::new();
    }
    if UnicodeWidthStr::width(s) <= width {
        return s.to_string();
    }
    let mut acc = String::new();
    for ch in s.chars() {
        let next = format!("{acc}{ch}");
        if UnicodeWidthStr::width(next.as_str()) > width.saturating_sub(1) {
            acc.push('…');
            break;
        }
        acc.push(ch);
    }
    acc
}

/// Fit a busy row into `width`, in priority order.
///
/// `parts[0]` is the live state — the reason the row exists at all. It is
/// truncated when the row is too narrow to hold it, never dropped: a spinner
/// alone says that something is happening but not WHAT, which is the only
/// thing the strip is for. Dropping it also silently discarded the elapsed /
/// tool / token parts behind it, because the caller splits the fitted text
/// back apart. Later parts are evidence/metadata and only fill what the live
/// state leaves, so the row degrades from the right.
fn fit_status(parts: &[String], width: usize) -> String {
    let Some(live) = parts.first() else {
        return String::new();
    };
    if UnicodeWidthStr::width(live.as_str()) > width {
        return truncate_to_width(live, width);
    }
    let mut out = live.clone();
    for part in &parts[1..] {
        let candidate = format!("{out} · {part}");
        if UnicodeWidthStr::width(candidate.as_str()) > width {
            break;
        }
        out = candidate;
    }
    out
}

/// Coarse status-strip phase for honesty checks (tests + render).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StatusPhase {
    /// Nothing running; strip is empty or holds a stale activity label.
    Idle,
    /// Model / tools are working (may show spinner).
    Busy,
    /// Blocked on the human (approval, clarification, or similar overlay).
    AwaitingUser,
}

/// Which phase the workbench status strip should present.
///
/// Awaiting-user always wins over Busy so a spinner never implies the model is
/// still progressing while an approval/clarification overlay is open.
pub(crate) fn status_phase(state: &AppState) -> StatusPhase {
    if let Some(overlay) = &state.overlay {
        match overlay {
            crate::overlay::Overlay::Approval(_)
            | crate::overlay::Overlay::Clarification(_)
            | crate::overlay::Overlay::DefinitionTrust(_) => {
                return StatusPhase::AwaitingUser;
            }
            // The exit dialog asks the user what to do, but the runtime keeps
            // working underneath it. Reporting AwaitingUser would hide the
            // very work the decision is about, so the ordinary phase stands.
            crate::overlay::Overlay::ConfirmExit(_) => {}
            // Pickers are also user-blocked, but they are local chrome, not
            // runtime waits — still treat as awaiting-user for honesty.
            crate::overlay::Overlay::ModelPicker(_)
            | crate::overlay::Overlay::DefaultModelPicker(_)
            | crate::overlay::Overlay::ModePicker(_)
            | crate::overlay::Overlay::ThemePicker(_)
            | crate::overlay::Overlay::CollabPicker(_)
            | crate::overlay::Overlay::UnsupportedMedia(_)
            | crate::overlay::Overlay::CheckpointPicker(_)
            | crate::overlay::Overlay::ConfirmCheckpointRestore(_)
            | crate::overlay::Overlay::ConfirmSessionDelete(_)
            | crate::overlay::Overlay::ConfirmSchedule(_)
            | crate::overlay::Overlay::ConfirmRecovery(_)
            | crate::overlay::Overlay::ThinkingPicker(_)
            | crate::overlay::Overlay::ReviewScopePicker(_)
            | crate::overlay::Overlay::SecretReview(_)
            | crate::overlay::Overlay::SecurePaste(_) => {
                return StatusPhase::AwaitingUser;
            }
        }
    }
    match state.status {
        RuntimeStatus::Busy => StatusPhase::Busy,
        RuntimeStatus::Idle | RuntimeStatus::Error => StatusPhase::Idle,
    }
}

/// First status-strip row. Prefer [`status_lines`] when the wait disclosure
/// may occupy more than one row.
/// Status strip: one headline, then a compact disclosure of the wait target.
pub(crate) fn status_lines(state: &AppState, width: usize) -> Vec<Line<'static>> {
    status_lines_with(state, width, true)
}

/// The runtime side of the state strip (see `workbench::state_strip`).
///
/// `stats` false keeps only the live label. Background and issue entries
/// claim their space before the secondary numbers (elapsed, tool count, tokens). A shape with
/// no separate stats (idle label, blocked wait, awaiting-user hint) is the same
/// line either way.
pub(crate) fn status_strip_line(state: &AppState, width: usize, stats: bool) -> Line<'static> {
    status_lines_with(state, width, stats)
        .into_iter()
        .next()
        .unwrap_or_else(|| Line::from(""))
}

fn status_lines_with(state: &AppState, width: usize, stats: bool) -> Vec<Line<'static>> {
    use crate::runtime_status::StatusFocus;
    let theme = &state.theme;
    let t = state.t();
    match crate::runtime_status::status_focus(state) {
        StatusFocus::AwaitingUser => {
            if let Some(overlay) = &state.overlay {
                if matches!(
                    overlay,
                    crate::overlay::Overlay::Clarification(_)
                        | crate::overlay::Overlay::Approval(_)
                ) {
                    // The card IS the wait: it names the question (or the
                    // command) and the keys that resolve it. A status line above
                    // it would repeat the same fact.
                    return vec![Line::from("")];
                }
                if let Some(hint) = overlay.status_hint(t) {
                    return vec![Line::from(Span::styled(
                        truncate_to_width(hint, width),
                        Style::default().fg(theme.status.warning),
                    ))];
                }
            }
            // Any other user-blocked overlay owns the interaction; the normal
            // runtime line yields instead of competing with it.
            return vec![Line::from("")];
        }
        StatusFocus::LinkBlocked => {
            let failure = match &state.link_status {
                crate::state::RuntimeLinkView::Incompatible { failure }
                | crate::state::RuntimeLinkView::Unavailable { failure } => failure,
                _ => return vec![Line::from("")],
            };
            let body = crate::runtime_status::link_blocked_body(failure, t);
            return exclusive_lines("✕ ", &body, theme.status.error, width);
        }
        StatusFocus::LinkReconnect => {
            let crate::state::RuntimeLinkView::Reconnecting {
                attempt,
                max_attempts,
                retry_at,
            } = &state.link_status
            else {
                return vec![Line::from("")];
            };
            let remaining = retry_at
                .saturating_duration_since(std::time::Instant::now())
                .as_secs();
            let body =
                crate::runtime_status::link_reconnect_body(*attempt, *max_attempts, remaining, t);
            let marker = status_marker(spinner_frame(state.tick));
            return exclusive_lines(&marker, &body, theme.status.warning, width);
        }
        StatusFocus::ModelRetry => {
            let Some(rc) = &state.reconnecting else {
                return vec![Line::from("")];
            };
            let body = crate::runtime_status::retry_body(rc, t, std::time::Instant::now());
            let marker = status_marker(spinner_frame(state.tick));
            return exclusive_lines(&marker, &body, theme.status.warning, width);
        }
        StatusFocus::TurnFailed => {
            let body = turn_failed_body(state, t);
            return exclusive_lines("✕ ", &body, theme.status.error, width);
        }
        StatusFocus::Progress(kind) => {
            let body = match kind {
                leveler_client_protocol::UiActivityKind::Compaction => {
                    t.compacting_context.to_string()
                }
                leveler_client_protocol::UiActivityKind::Recovery => state
                    .activity
                    .clone()
                    .filter(|label| !label.trim().is_empty())
                    .unwrap_or_else(|| t.startup_recovery_running_status.to_string()),
                leveler_client_protocol::UiActivityKind::Initialization => {
                    if state.startup_recovery_running {
                        t.startup_recovery_running_status.to_string()
                    } else {
                        t.initializing.to_string()
                    }
                }
            };
            let marker = status_marker(spinner_frame(state.tick));
            let text = truncate_to_width(&format!("{marker}{body}"), width);
            return vec![Line::from(Span::styled(
                text,
                Style::default().fg(theme.status.info),
            ))];
        }
        StatusFocus::Normal => {}
    }
    // Notices live on their own Notice Surface row above this strip (see
    // `workbench::render_notice`); never fold them into the status strip, so a
    // transient notice and persistent execution state stay separate rows.
    match state.status {
        RuntimeStatus::Busy => vec![busy_status_line(state, width, stats)],
        RuntimeStatus::Error | RuntimeStatus::Idle => idle_status_lines(state),
    }
}

/// A blocking status row owns the whole area. The row is one logical line
/// when it fits; a narrow terminal wraps it instead of dropping the reason,
/// code, attempt count or countdown. Every wrapped row shares the semantic
/// colour, and the left marker is the same animated glyph as the busy row.
fn exclusive_lines(
    marker: &str,
    body: &str,
    color: ratatui::style::Color,
    width: usize,
) -> Vec<Line<'static>> {
    let text = format!("{marker}{body}");
    crate::render::wrap(&text, width.max(1))
        .into_iter()
        .map(|row| Line::from(Span::styled(row, Style::default().fg(color))))
        .collect()
}

/// The terminal failure reason, its real available code and the count of other
/// active issues. The failure block is the one record; this only presents its
/// already-safe summary.
fn turn_failed_body(state: &AppState, t: &crate::i18n::UiText) -> String {
    let issues = crate::issue::issue_summary(state);
    let base = state
        .transcript
        .last_failure_block()
        .map(|block| block.summary.trim())
        .filter(|summary| !summary.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| t.failure_title.to_string());
    let rest = issues.total.saturating_sub(1);
    let suffix = if rest > 0 {
        format!(" +{rest}")
    } else {
        String::new()
    };
    format!("{base}{suffix}{}", crate::workbench::STRIP_ARROW)
}

/// The strip when this TUI is not driving a turn: the activity label if there
/// is one, otherwise an empty row.
fn idle_status_lines(state: &AppState) -> Vec<Line<'static>> {
    let theme = &state.theme;
    if state.team.active().next().is_some() {
        return Vec::new();
    }
    if let Some(label) = &state.activity {
        vec![Line::from(Span::styled(
            format!("… {label}"),
            Style::default().fg(theme.text.secondary),
        ))]
    } else {
        vec![Line::from("")]
    }
}

const WAIT_MARKER: &str = "◌";

/// Plan and runtime reserve the same one-cell marker plus one-cell gap.
pub(crate) fn status_marker(glyph: &str) -> String {
    let width = UnicodeWidthStr::width(glyph);
    debug_assert_eq!(width, 1);
    format!("{glyph} ")
}

/// The busy runtime line. Plan progress lives on its own row.
fn busy_status_line(state: &AppState, width: usize, stats: bool) -> Line<'static> {
    let theme = &state.theme;
    let t = state.t();
    let wait = crate::wait_status::project(state);
    // The roster owns the live status when the active children belong to this
    // turn's Main. A session-level review's children are not Main's work: they
    // run in the background, so letting them blank this line would hide what
    // Main itself is waiting on while the review runs.
    if state.team.active().next().is_some()
        && !state
            .team
            .active()
            .all(|child| state.transcript.is_live_review_child(&child.id))
        && wait.as_ref().is_none_or(|view| {
            matches!(
                view.kind,
                crate::wait_status::WaitKind::Model | crate::wait_status::WaitKind::ChildAgent
            )
        })
    {
        return Line::from("");
    }
    if let Some(view) = wait.as_ref()
        && !matches!(
            view.kind,
            crate::wait_status::WaitKind::Model | crate::wait_status::WaitKind::Approval
        )
    {
        return blocked_wait_lines(state, view, width)
            .into_iter()
            .next()
            .unwrap_or_else(|| Line::from(""));
    }

    let frame = SPINNER[(state.tick as usize) % SPINNER.len()];
    let waiting_on_model = match wait.as_ref() {
        Some(view) => view.kind == crate::wait_status::WaitKind::Model,
        None => state.activity.is_none(),
    };
    let mut reconnected_confirmation = false;
    let label = match state.finalization_stage {
        Some(FinalizationStage::SettlingDependencies) => t.finalizing_dependencies.to_string(),
        Some(FinalizationStage::Review) => t.finalizing_review.to_string(),
        Some(FinalizationStage::ResolvingOutcome) => t.finalizing_outcome.to_string(),
        Some(FinalizationStage::PublishingTerminal) => t.finalizing_terminal.to_string(),
        // Reasoning already arriving means the model is answering, not being
        // waited on. Same rule as a command heartbeat or a finalization stage:
        // never print a bare "等待模型" when a more specific stage is known.
        // Only that word is replaced — a running command still owns the line.
        None => {
            // The transport accepted a fresh attempt after a retry. Brief
            // confirmation, then the normal streaming status returns. It
            // only stands in for the GENERIC model wait: a running command
            // or tool is the more specific fact and keeps the line.
            if waiting_on_model
                && state
                    .reconnected_until
                    .is_some_and(|at| at > std::time::Instant::now())
            {
                reconnected_confirmation = true;
                t.reconnected.to_string()
            } else {
                match (waiting_on_model, state.transcript.is_thinking()) {
                    (true, true) => t.thinking.to_string(),
                    (true, false) => t.waiting_model.to_string(),
                    (false, _) => state
                        .activity
                        .clone()
                        .unwrap_or_else(|| t.waiting_model.to_string()),
                }
            }
        }
    };
    let turn_mode = if state.goal_mode_active {
        format!("{} · ", t.goal_mode)
    } else {
        String::new()
    };
    // An activity that owns a clock — a long command's heartbeat — reports its
    // own elapsed. Appending the turn's as well printed two adjacent durations
    // with nothing to tell them apart.
    let marker = status_marker(frame);
    let mut parts = vec![format!("{marker}{turn_mode}{label}")];
    parts.push(fmt_elapsed(
        state.activity_elapsed_secs.unwrap_or(state.elapsed_secs),
    ));
    // How much work the turn has actually done. Zero is not reported — nothing
    // has happened, and a "0 次工具" reads as a measurement of nothing.
    if state.turn_tool_calls > 0 {
        parts.push(
            t.tool_calls_n
                .replacen("{}", &state.turn_tool_calls.to_string(), 1)
                .trim_start_matches([' ', '\u{b7}'])
                .trim()
                .to_string(),
        );
    }
    // Totals are only reported when a round ENDS, so on their own they
    // freeze for the whole of the next round. Show them, then always
    // append the live estimate for the round in flight — that is the
    // only number that moves while the model is thinking.
    if state.token_input > 0 || state.token_output > 0 {
        parts.push(format!(
            "↑{} ↓{}",
            fmt_tokens(state.token_input),
            fmt_tokens(state.token_output)
        ));
    }
    if let Some(est) = streaming_output_estimate(state) {
        parts.push(format!("↓~{}", fmt_tokens(est)));
    }
    let live_part = parts[0].clone();
    let text = if stats {
        fit_status(&parts, width)
    } else {
        fit_status(&parts[..1], width)
    };
    let rest = text.strip_prefix(frame).unwrap_or(&text);
    // The first part is the live state; everything appended after it is
    // evidence/metadata. Only the thing happening now takes the accent.
    let (live, metrics) = if text.starts_with(&live_part) {
        let active_end = live_part.len();
        (&text[frame.len()..active_end], &text[active_end..])
    } else {
        // At very narrow widths the first part itself is truncated.
        (rest, "")
    };
    let semantic = if reconnected_confirmation {
        theme.status.success
    } else {
        theme.status.info
    };
    Line::from(vec![
        Span::styled(
            frame.to_string(),
            Style::default().fg(semantic).add_modifier(Modifier::BOLD),
        ),
        Span::styled(live.to_string(), Style::default().fg(semantic)),
        Span::styled(
            metrics.to_string(),
            Style::default().fg(theme.text.secondary),
        ),
    ])
}

fn blocked_wait_lines(
    state: &AppState,
    view: &crate::wait_status::WaitView,
    width: usize,
) -> Vec<Line<'static>> {
    let theme = &state.theme;
    let t = state.t();
    let turn_mode = if state.goal_mode_active {
        format!("{} · ", t.goal_mode)
    } else {
        String::new()
    };
    let headline = crate::wait_status::headline(view, t);
    // A live wait is a running state, so its marker advances on the same
    // time-based clock as every other live surface. Time, not frames: a burst
    // of background output repaints many frames and must not spin it faster.
    // Reduced motion keeps the static marker and loses no fact.
    let marker = if state.live_animation {
        SPINNER[(state.motion_clock.as_millis() / 120) as usize % SPINNER.len()]
    } else {
        WAIT_MARKER
    };
    let text = truncate_to_width(
        &format!("{}{turn_mode}{headline}", status_marker(marker)),
        width,
    );
    let rest = text.strip_prefix(marker).unwrap_or(&text);
    vec![Line::from(vec![
        Span::styled(marker.to_string(), Style::default().fg(theme.status.info)),
        Span::styled(rest.to_string(), Style::default().fg(theme.status.info)),
    ])]
}

/// Sparse top chrome: `⑂ branch · ~/path` only. Trust signals sit by the
/// prompt (composer bottom-border trust chip).
/// Collapse a repository path's `$HOME` prefix to `~` for display, or `—` when
/// no repo is set. Shared by the header, workbench, and splash surfaces so the
/// collapse rule stays in one place.
pub(crate) fn home_collapsed_repo(state: &AppState) -> String {
    let Some(repo) = state.repository.as_deref() else {
        return "—".to_string();
    };
    let repo = leveler_core::path::display_path(std::path::Path::new(repo));
    match leveler_core::environment().var_os("HOME") {
        Some(h) => {
            let home = leveler_core::path::display_path(std::path::Path::new(&h));
            if repo == home {
                return "~".to_string();
            }
            match repo.strip_prefix(home.as_ref()) {
                Some(rest) if rest.starts_with('\\') || rest.starts_with('/') => {
                    format!("~{rest}")
                }
                _ => repo.into_owned(),
            }
        }
        None => repo.into_owned(),
    }
}

pub(crate) fn header_line(state: &AppState, width: usize) -> Line<'static> {
    let theme = &state.theme;
    let branch = state.branch.as_deref().unwrap_or("—");
    let repo_disp = home_collapsed_repo(state);

    let full = format!("⑂ {branch} · {repo_disp}");
    let mid = format!("⑂ {branch}");
    let text = [full.as_str(), mid.as_str(), branch]
        .into_iter()
        .find(|s| UnicodeWidthStr::width(*s) <= width)
        .unwrap_or(branch)
        .to_string();

    Line::from(Span::styled(
        truncate_to_width(&text, width),
        Style::default().fg(theme.text.secondary),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A runtime-projected Thinking Level, for the chip tests.
    fn thinking_state(
        level: leveler_model::ThinkingLevel,
    ) -> leveler_client_protocol::UiThinkingState {
        leveler_client_protocol::UiThinkingState {
            configured: level,
            session_override: None,
            current: level,
            effective: level,
            access: leveler_client_protocol::UiThinkingAccess::Adjustable,
            choices: vec![leveler_model::ThinkingLevel::Auto, level],
            off_mode: None,
        }
    }

    fn test_state() -> AppState {
        AppState::new(
            crate::theme::Theme::no_color(),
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

    // ── §8: the live activity line, and only real facts on it ──────────────

    fn busy_line(state: &AppState) -> String {
        status_lines(state, 140)
            .first()
            .map(|l| {
                l.spans
                    .iter()
                    .map(|sp| sp.content.as_ref())
                    .collect::<String>()
            })
            .unwrap_or_default()
    }

    fn plan_at(current: usize, total: usize) -> leveler_client_protocol::UiPlan {
        leveler_client_protocol::UiPlan {
            steps: (0..total)
                .map(|i| leveler_client_protocol::UiPlanStep {
                    index: i,
                    description: format!("step {}", i + 1),
                    status: match i.cmp(&current) {
                        std::cmp::Ordering::Less => leveler_client_protocol::PlanStepStatus::Done,
                        std::cmp::Ordering::Equal => {
                            leveler_client_protocol::PlanStepStatus::Running
                        }
                        std::cmp::Ordering::Greater => {
                            leveler_client_protocol::PlanStepStatus::Pending
                        }
                    },
                })
                .collect(),
            state: Default::default(),
        }
    }

    /// A1: the live line says WHAT is running and how much work the turn has
    /// done. It never states plan progress — the merged strip's plan indicator
    /// is the single owner of that fact, and a second copy on this line read as
    /// two authorities for one number.
    #[test]
    fn the_live_line_reports_work_but_never_repeats_plan_progress() {
        let mut state = test_state();
        state.status = RuntimeStatus::Busy;
        state.activity = Some("正在检查 WorkerConfig".into());
        state.plan = Some(plan_at(1, 4));
        state.turn_tool_calls = 3;
        state.elapsed_secs = 12;
        let line = busy_line(&state);
        assert!(line.contains("正在检查 WorkerConfig"), "{line}");
        assert!(line.contains("3 次工具"), "{line}");
        assert!(line.contains("12s"), "{line}");
        for duplicate in ["第 2/4 步进行中", "进行中", "2/4", "步骤"] {
            assert!(
                !line.contains(duplicate),
                "plan progress belongs to the plan indicator alone: {line}"
            );
        }
    }

    /// A2: no plan, no step counter. A turn with no plan must not be given
    /// "步骤 1/1" to look busy.
    #[test]
    fn without_a_plan_the_live_line_claims_no_step() {
        let mut state = test_state();
        state.status = RuntimeStatus::Busy;
        state.activity = Some("正在分析".into());
        state.turn_tool_calls = 2;
        let line = busy_line(&state);
        assert!(!line.contains("步骤"), "{line}");
        assert!(!line.contains('/'), "no invented fraction: {line}");
        assert!(line.contains("2 次工具"), "{line}");
    }

    /// A3: nothing has run yet, so nothing is counted. A "0 次工具" would be
    /// chrome pretending to be a measurement.
    #[test]
    fn a_turn_with_no_tool_calls_yet_shows_no_count() {
        let mut state = test_state();
        state.status = RuntimeStatus::Busy;
        state.activity = Some("正在思考".into());
        assert!(
            !busy_line(&state).contains("次工具"),
            "{}",
            busy_line(&state)
        );
    }

    #[test]
    fn token_estimate_scales_with_text() {
        assert_eq!(estimate_tokens(""), 0);
        let short = estimate_tokens("介绍一下这个项目");
        let long = estimate_tokens(&"介绍一下这个项目".repeat(10));
        assert!(long > short);
        assert_eq!(estimate_tokens("abcd"), 1);
    }

    /// No snapshot and no provider reading: the chip is hidden. The gauge never
    /// falls back to an estimate of the visible transcript, because that number
    /// is not the next request's projection.
    #[test]
    fn the_context_gauge_is_hidden_until_a_reading_exists() {
        let mut state = test_state();
        state.token_input = 0;
        state.context_window_tokens = 0;
        assert!(
            footer_ctx_chip(&state).is_none(),
            "nothing to report means nothing is shown"
        );
        // A provider reading on its own is the model-window axis, not a guess,
        // and the chip names its denominator.
        state.token_input = 41_181;
        state.context_window_tokens = 1_048_576;
        assert_eq!(footer_ctx_chip(&state).as_deref(), Some("3%/1M 模型窗口"));
    }

    /// One estimator for the product: this module reports the same number for
    /// the same text as the crate that drives compaction pressure.
    #[test]
    fn the_estimate_is_the_model_crates_estimate() {
        for text in ["hello world", "介绍一下这个项目", "混合中文and ascii", ""] {
            assert_eq!(
                estimate_tokens(text),
                u32::try_from(leveler_model::estimate::estimate_text(text)).unwrap(),
                "{text}"
            );
        }
    }

    #[test]
    fn header_is_branch_and_path_only() {
        let mut state = test_state();
        state.branch = Some("kcn".into());
        state.repository = Some("/Users/example/projects/example-service".into());
        state.model_label = "deepseek/v3".into();
        state.mode_label = "Assisted".into();
        let header = header_line(&state, 120).to_string();
        assert!(header.contains("kcn"), "{header}");
        assert!(
            header.contains("example-service") || header.contains("projects"),
            "{header}"
        );
        assert!(
            !header.contains("deepseek") && !header.contains("替我审批"),
            "model/perm belong near prompt, not header: {header}"
        );
    }

    #[test]
    fn compact_token_and_footer_ctx_chip() {
        assert_eq!(fmt_tokens_compact(41181), "41k");
        assert_eq!(fmt_tokens_compact(1_048_576), "1M");
        assert_eq!(fmt_tokens_compact(900), "900");
        let mut state = test_state();
        state.token_input = 41_181;
        state.context_window_tokens = 1_048_576;
        assert_eq!(footer_ctx_chip(&state).as_deref(), Some("3%/1M 模型窗口"));
        assert_eq!(footer_cache_chip(&state), None);
        assert_eq!(
            footer_usage_line(&state, 30)
                .map(|line| line.to_string())
                .as_deref(),
            Some("█░░░░░░░ 3%/1M 模型窗口")
        );
        state.token_input = 1000;
        state.token_cached = 420;
        assert_eq!(footer_cache_chip(&state).as_deref(), Some("缓存 42%"));
        // Both chips read the provider's own numbers: the window axis is the
        // reported prompt, and the percentage follows it.
        assert_eq!(
            footer_usage_line(&state, 60)
                .map(|line| line.to_string())
                .as_deref(),
            Some("█░░░░░░░ 0%/1M 模型窗口 · 缓存 42%")
        );
    }

    fn accounting_with(
        window: u32,
        capacity: u32,
        compact_at: u32,
        used: u64,
        reservation: u32,
    ) -> leveler_model::ContextAccounting {
        let projection = leveler_model::RequestProjection::project(
            &[leveler_model::Message::text(
                leveler_model::Role::User,
                "hello",
            )],
            &[],
            leveler_model::ReasoningReplayContract::NONE,
            leveler_model::ReasoningRetention::All,
        );
        let mut accounting = leveler_model::ContextAccounting::compute(
            leveler_model::ModelRef::new("m", "m"),
            &projection,
            Some(window),
            Some(compact_at),
            None,
        );
        accounting.used_tokens = used;
        accounting.with_input_budget(Some(capacity), Some(reservation), Some(0))
    }

    /// The footer measures the SAME axis as compaction: projected input over
    /// the effective input capacity. A 1M model reserving 655k for completion
    /// can be at 25% of its input capacity while it is only 9% of the model
    /// window; showing the window percentage would read as "nowhere near a
    /// fold" exactly when the soft threshold is close.
    #[test]
    fn footer_ctx_chip_uses_the_effective_input_capacity() {
        let mut state = test_state();
        state.context.loaded = Some(accounting_with(
            1_048_576, 393_216, 334_233, 100_000, 655_360,
        ));
        assert_eq!(
            footer_ctx_chip(&state).as_deref(),
            Some("25%/393k 输入容量")
        );

        // With no resolved capacity the chip names the model window instead
        // of pretending a compaction axis exists.
        state.context.loaded = Some(accounting_with(128_000, 0, 64_000, 40_000, 0));
        // A zero capacity is not a capacity: drop it as the runtime does.
        if let Some(acc) = state.context.loaded.as_mut() {
            acc.input_capacity_tokens = None;
        }
        assert_eq!(
            footer_ctx_chip(&state).as_deref(),
            Some("31%/128k 模型窗口")
        );
    }

    /// A provider-anchored effective usage drives the footer gauge, while the
    /// estimator breakdown stays available for the context page.
    #[test]
    fn footer_ctx_chip_reads_the_provider_anchored_usage() {
        let mut state = test_state();
        let mut acc = accounting_with(1_000_000, 994_880, 786_432, 668_000, 384_000);
        acc = acc.with_context_budget(
            Some(994_880),
            Some(340_000),
            Some(384_000),
            Some(384_000),
            4_096,
            Some(208_448),
        );
        assert_eq!(acc.used_tokens, 668_000);
        assert_eq!(acc.context_usage_tokens(), 340_000);
        state.context.loaded = Some(acc);
        assert_eq!(
            footer_ctx_chip(&state).as_deref(),
            Some("34%/994k 输入容量")
        );
    }

    /// The provider's reported prompt tokens are a different measurement
    /// (actual vs projected) and must never be spliced into the gauge.
    #[test]
    fn the_context_chip_never_splices_provider_tokens_into_the_projection() {
        let mut state = test_state();
        state.context.loaded = Some(accounting_with(128_000, 96_000, 81_600, 10_000, 32_000));
        state.token_input = 20_000;
        assert_eq!(
            footer_ctx_chip(&state).as_deref(),
            Some("10%/96k 输入容量"),
            "provider input must not change the projected percentage"
        );

        // Same rule on the model-window axis when no capacity was resolved.
        let projection = leveler_model::RequestProjection::project(
            &[leveler_model::Message::text(
                leveler_model::Role::User,
                "x".repeat(40_000),
            )],
            &[],
            leveler_model::ReasoningReplayContract::NONE,
            leveler_model::ReasoningRetention::All,
        );
        let mut window_only = leveler_model::ContextAccounting::compute(
            leveler_model::ModelRef::new("m", "m"),
            &projection,
            Some(128_000),
            None,
            None,
        );
        window_only.used_tokens = 10_000;
        state.context.loaded = Some(window_only);
        assert_eq!(footer_ctx_chip(&state).as_deref(), Some("7%/128k 模型窗口"));
    }

    /// Bar fill and color read the same compaction axis: capacity for the
    /// share, and the runtime's own pressure classification for the color.
    #[test]
    fn footer_bar_and_color_follow_the_compaction_axis() {
        let mut state = test_state();
        state.theme = crate::theme::Theme::dark();
        state.token_input = 1000;
        state.token_cached = 970;
        state.context.loaded = Some(accounting_with(
            1_048_576, 655_360, 622_592, 100_000, 393_216,
        ));
        assert_eq!(
            footer_ctx_chip(&state).as_deref(),
            Some("15%/655k 输入容量")
        );
        assert_eq!(
            footer_usage_line(&state, 80).unwrap().to_string(),
            "██░░░░░░ 15%/655k 输入容量 · 缓存 97%"
        );
        for (used, fold_soft, expected_pct, filled, color) in [
            (500_000, false, 76, 7, state.theme.status.warning),
            (630_000, true, 96, 8, state.theme.status.error),
        ] {
            let accounting = accounting_with(1_048_576, 655_360, 622_592, used, 393_216);
            assert_eq!(
                accounting.fold_state,
                if fold_soft {
                    leveler_model::FoldRequirement::Soft
                } else {
                    leveler_model::FoldRequirement::None
                }
            );
            state.context.loaded = Some(accounting);
            let line = footer_usage_line(&state, 80).unwrap();
            assert_eq!(
                footer_ctx_chip(&state).unwrap(),
                format!("{expected_pct}%/655k 输入容量")
            );
            assert_eq!(line.spans[0].content.as_ref(), "█".repeat(filled));
            assert_eq!(line.spans[0].style.fg, Some(color));
        }
    }

    #[test]
    fn footer_does_not_invent_a_window_for_a_loaded_snapshot() {
        let mut state = test_state();
        state.token_input = 10_000;
        state.context_window_tokens = 128_000;
        let projection = leveler_model::RequestProjection::project(
            &[leveler_model::Message::text(
                leveler_model::Role::User,
                "hello",
            )],
            &[],
            leveler_model::ReasoningReplayContract::NONE,
            leveler_model::ReasoningRetention::All,
        );
        let mut acc = leveler_model::ContextAccounting::compute(
            leveler_model::ModelRef::new("m", "m"),
            &projection,
            None,
            None,
            None,
        )
        .with_input_budget(Some(96_000), Some(32_000), Some(0));
        acc.used_tokens = 10_000;
        state.context.loaded = Some(acc);
        assert_eq!(footer_ctx_chip(&state), None);
    }

    #[test]
    fn clock_formats_as_24h_hh_mm_without_seconds() {
        let at = |h, m, s| chrono::NaiveTime::from_hms_opt(h, m, s).unwrap();
        assert_eq!(fmt_clock(at(0, 5, 0)), "00:05");
        assert_eq!(fmt_clock(at(9, 7, 0)), "09:07");
        assert_eq!(fmt_clock(at(22, 22, 59)), "22:22");
        assert_eq!(fmt_clock(at(23, 59, 0)), "23:59");
    }

    /// The clock is no longer glued to the usage chips: the row's owner places
    /// the clock as its own far-right cell. Usage is just the chips.
    #[test]
    fn footer_usage_line_reports_the_runtime_chips_only() {
        let mut state = test_state();
        state.context_window_tokens = 1_048_576;
        state.token_input = 254_000;
        // 99% of the prompt was served from cache. The cache chip and the
        // window axis read the SAME provider reading; neither is estimated.
        state.token_cached = 251_460;
        state.clock_label = "22:22".into();
        assert_eq!(
            footer_usage_line(&state, 80)
                .map(|line| line.to_string())
                .as_deref(),
            Some("██░░░░░░ 24%/1M 模型窗口 · 缓存 99%")
        );
    }

    /// A session with no usage has no usage row at all; the clock is placed
    /// independently by `workbench::render_footer`.
    #[test]
    fn footer_usage_line_is_hidden_without_usage() {
        let mut state = test_state();
        state.clock_label = "09:07".into();
        assert_eq!(footer_usage_line(&state, 100), None);
    }

    #[test]
    fn goal_mode_is_visible_in_status() {
        let mut state = test_state();
        state.status = RuntimeStatus::Busy;
        state.goal_mode_active = true;
        let status = status_lines(&state, 120)[0].to_string();
        assert!(status.contains("目标模式"), "status: {status}");
        assert!(status.contains("等待模型"), "status: {status}");
    }

    /// Reasoning tokens arriving is not waiting. A real turn sat on
    /// "等待模型 · 12m 00s" while `↓~35,348` climbed beside it — twelve minutes
    /// of a word that says nothing is happening, with the only evidence to the
    /// contrary being a raw token counter. The status line already refuses a
    /// bare "等待模型" whenever a more specific stage is known; the model
    /// streaming its reasoning is one.
    #[test]
    fn streaming_reasoning_is_not_reported_as_waiting() {
        let mut state = test_state();
        state.status = RuntimeStatus::Busy;
        state
            .transcript
            .append_thought(&"先确认环境，再决定怎么落盘……".repeat(20));
        let status = status_lines(&state, 120)[0].to_string();
        assert!(status.contains("思考"), "status: {status}");
        assert!(!status.contains("等待模型"), "status: {status}");
    }

    /// A running command owns the status line. Reasoning text left over from
    /// before it started must not displace its heartbeat.
    #[test]
    fn a_running_command_still_outranks_streaming_reasoning() {
        let mut state = test_state();
        state.status = RuntimeStatus::Busy;
        state.transcript.append_thought(&"……".repeat(40));
        state.activity = Some("运行 cargo test".into());
        let status = status_lines(&state, 120)[0].to_string();
        assert!(status.contains("运行 cargo test"), "status: {status}");
    }

    /// Before a single reasoning token arrives, waiting is exactly what it is.
    #[test]
    fn an_idle_model_call_still_reads_as_waiting() {
        let mut state = test_state();
        state.status = RuntimeStatus::Busy;
        let status = status_lines(&state, 120)[0].to_string();
        assert!(status.contains("等待模型"), "status: {status}");
    }

    #[test]
    fn busy_status_colors_the_live_label_but_not_its_metrics() {
        let mut state = test_state();
        state.theme = crate::theme::Theme::dark();
        state.status = RuntimeStatus::Busy;
        state.elapsed_secs = 2;
        state.token_input = 224_318;
        state.token_output = 3_563;

        let line = status_lines(&state, 120)[0].clone();
        let label = line
            .spans
            .iter()
            .find(|span| span.content.contains("等待模型"))
            .expect("live status label");
        let metrics = line
            .spans
            .iter()
            .find(|span| span.content.contains("2s"))
            .expect("elapsed and token metrics");

        assert_eq!(label.style.fg, Some(state.theme.status.info));
        assert_eq!(metrics.style.fg, Some(state.theme.text.secondary));
    }

    #[test]
    fn finalizing_status_names_the_runtime_stage_not_the_model() {
        let mut state = test_state();
        state.status = RuntimeStatus::Busy;
        state.finalization_stage = Some(FinalizationStage::Review);
        let status = status_lines(&state, 120)[0].to_string();
        assert!(status.contains("正在完成评审"), "status: {status}");
        assert!(!status.contains("等待模型"), "status: {status}");
    }

    #[test]
    fn header_prefers_branch_when_narrow() {
        let mut state = test_state();
        state.branch = Some("main".into());
        state.repository = Some("/very/long/path/to/a/repository".into());
        let narrow = header_line(&state, 12).to_string();
        assert!(narrow.contains("main") || narrow.contains("⑂"), "{narrow}");
    }

    #[test]
    fn permission_chip_labels_are_english_product_terms() {
        let mut state = test_state();
        state.permission_contract = leveler_client_protocol::PermissionContract::V2;
        state.mode_label = "Assisted".into();
        assert_eq!(permission_chip_label(&state), "auto");
        state.mode_label = "RequestApproval".into();
        assert_eq!(permission_chip_label(&state), "ask");
        state.mode_label = "FullAccess".into();
        assert_eq!(permission_chip_label(&state), "full");
    }

    /// A V1 session keeps its old behavior and says so: the same tier name
    /// means something different under V2, and Full is identical either way.
    #[test]
    fn legacy_sessions_mark_the_contract_on_the_tier_chip() {
        let mut state = test_state();
        state.permission_contract = leveler_client_protocol::PermissionContract::V1;
        state.mode_label = "Assisted".into();
        assert_eq!(permission_chip_label(&state), "auto·v1");
        state.mode_label = "RequestApproval".into();
        assert_eq!(permission_chip_label(&state), "ask·v1");
        state.mode_label = "FullAccess".into();
        assert_eq!(permission_chip_label(&state), "full");
    }

    #[test]
    fn runtime_chip_strips_provider_and_shows_effort() {
        let mut state = test_state();
        state.permission_contract = leveler_client_protocol::PermissionContract::V2;
        state.model_label = "deepseek/deepseek-v4-flash".into();
        state.thinking = Some(thinking_state(leveler_model::ThinkingLevel::Max));
        state.mode_label = "RequestApproval".into();
        state.collaboration = "chat".into();
        assert_eq!(
            runtime_status_chip(&state, 80),
            "deepseek-v4-flash (max) · ask · chat",
            "the level is CodeLeveler's word, and the provider's parameter never appears"
        );
    }

    #[test]
    fn runtime_chip_uses_effective_canonical_level_and_hides_unadjustable_models() {
        use leveler_client_protocol::UiThinkingAccess;
        use leveler_model::ThinkingLevel;
        let mut state = test_state();
        state.model_label = "provider/model".into();
        for level in [ThinkingLevel::High, ThinkingLevel::Max, ThinkingLevel::Auto] {
            state.thinking = Some(thinking_state(level));
            assert!(runtime_status_chip(&state, 80).starts_with(&format!("model ({level})")));
        }
        let thinking = state.thinking.as_mut().unwrap();
        thinking.current = ThinkingLevel::Medium;
        thinking.effective = ThinkingLevel::Auto;
        assert!(runtime_status_chip(&state, 80).starts_with("model (auto)"));
        for access in [UiThinkingAccess::Unsupported, UiThinkingAccess::Fixed] {
            state.thinking.as_mut().unwrap().access = access;
            let chip = runtime_status_chip(&state, 80);
            assert!(chip.starts_with("model ·"), "{chip}");
            assert!(!chip.contains('('), "{chip}");
        }
    }

    #[test]
    fn runtime_chip_omits_effort_when_unset() {
        let mut state = test_state();
        state.permission_contract = leveler_client_protocol::PermissionContract::V2;
        state.model_label = "deepseek/deepseek-v4-flash".into();
        state.thinking = None;
        state.mode_label = "RequestApproval".into();
        state.collaboration = "chat".into();
        let chip = runtime_status_chip(&state, 80);
        assert_eq!(chip, "deepseek-v4-flash · ask · chat");
        assert!(!chip.contains("think:"), "{chip}");
    }

    #[test]
    fn runtime_chip_shows_the_collaboration_axis() {
        let mut state = test_state();
        state.model_label = "deepseek/deepseek-v4-flash".into();
        state.thinking = None;
        state.mode_label = "Assisted".into();
        for axis in ["goal", "chat", "plan"] {
            state.collaboration = axis.into();
            let chip = runtime_status_chip(&state, 80);
            assert!(
                chip.contains(axis),
                "the current session axis must be visible without knowing a slash command: {chip}"
            );
        }
    }

    #[test]
    fn runtime_chip_keeps_provider_when_model_names_collide() {
        let mut state = test_state();
        state.model_label = "openai/gpt-5".into();
        state.available_models = vec![
            leveler_client_protocol::ModelRef::parse("openai/gpt-5").unwrap(),
            leveler_client_protocol::ModelRef::parse("azure/gpt-5").unwrap(),
        ];
        state.mode_label = "Assisted".into();
        state.collaboration = "chat".into();
        assert!(
            runtime_status_chip(&state, 80).starts_with("openai/gpt-5"),
            "{}",
            runtime_status_chip(&state, 80)
        );
    }

    fn chip_parts(chip: &str) -> Vec<&str> {
        chip.split(" · ").collect()
    }

    /// Collaboration and permission outrank the model decoration. Effort is
    /// dropped, and the model is shortened, before either control disappears.
    #[test]
    fn runtime_chip_keeps_controls_ahead_of_model_decoration() {
        let mut state = test_state();
        state.permission_contract = leveler_client_protocol::PermissionContract::V2;
        state.model_label = "deepseek/deepseek-v4-flash".into();
        state.thinking = Some(thinking_state(leveler_model::ThinkingLevel::Max));
        state.mode_label = "RequestApproval".into();
        state.collaboration = "chat".into();

        let mid = runtime_status_chip(&state, 31);
        assert!(UnicodeWidthStr::width(mid.as_str()) <= 31, "{mid}");
        assert!(chip_parts(&mid).contains(&"ask"), "{mid}");
        assert!(chip_parts(&mid).contains(&"chat"), "{mid}");
        assert!(
            !mid.contains("(max)"),
            "effort yields before the axis: {mid}"
        );

        let tight = runtime_status_chip(&state, 21);
        assert!(UnicodeWidthStr::width(tight.as_str()) <= 21, "{tight}");
        assert!(chip_parts(&tight).contains(&"ask"), "{tight}");
        assert!(chip_parts(&tight).contains(&"chat"), "{tight}");
        assert!(!tight.contains("(max)"), "{tight}");

        // `auto · goal` is 11 columns. Below that, the axis goes before
        // permission, and the model only keeps what the controls leave.
        state.mode_label = "Assisted".into();
        state.collaboration = "goal".into();
        let cramped = runtime_status_chip(&state, 10);
        assert!(UnicodeWidthStr::width(cramped.as_str()) <= 10, "{cramped}");
        assert!(chip_parts(&cramped).contains(&"auto"), "{cramped}");
        assert!(
            !chip_parts(&cramped).contains(&"goal"),
            "the axis yields only once the row cannot hold both controls: {cramped}"
        );
    }

    #[test]
    fn status_phase_idle_when_nothing_running() {
        let state = test_state();
        assert_eq!(status_phase(&state), StatusPhase::Idle);
        let text = status_lines(&state, 120)[0].to_string();
        assert!(
            text.is_empty() || !SPINNER.iter().any(|s| text.contains(s)),
            "idle must not look busy: {text}"
        );
    }

    #[test]
    fn the_exit_dialog_keeps_the_running_phase() {
        use crate::overlay::Overlay;
        use crate::overlay::exit_confirm::ExitConfirmOverlay;
        use crate::overlay::selection::SelectionModel;
        let mut state = test_state();
        state.status = RuntimeStatus::Busy;
        state.activity = Some("running tools".into());
        state.overlay = Some(Overlay::ConfirmExit(Box::new(ExitConfirmOverlay {
            model: SelectionModel::new("Work is running", Vec::new(), false),
            impact: crate::exit::ExitImpact::default(),
            compact: false,
        })));
        assert_eq!(
            status_phase(&state),
            StatusPhase::Busy,
            "the runtime keeps working while the exit decision is open"
        );
    }

    #[test]
    fn status_phase_busy_shows_spinner_activity() {
        let mut state = test_state();
        state.status = RuntimeStatus::Busy;
        state.activity = Some("running tools".into());
        state.tick = 0;
        assert_eq!(status_phase(&state), StatusPhase::Busy);
        let text = status_lines(&state, 120)[0].to_string();
        assert!(
            text.contains(SPINNER[0]) && text.contains("running tools"),
            "busy status: {text}"
        );
    }

    /// The row says WHAT is happening; the spinner only says THAT something
    /// is. A live part too wide for the row (a long running command, a narrow
    /// split-pane header) used to be dropped whole, leaving a bare spinner —
    /// and taking the elapsed / tool / token parts with it, because the caller
    /// splits the fitted text back apart. The row must always keep its label.
    #[test]
    fn a_busy_row_keeps_its_label_instead_of_a_bare_spinner() {
        let mut state = test_state();
        state.status = RuntimeStatus::Busy;
        state.goal_mode_active = true;
        state.activity = Some("运行 cargo test --workspace --all-targets".into());
        state.elapsed_secs = 12;
        state.turn_tool_calls = 3;
        state.token_input = 12_000;
        state.token_output = 800;
        state.tick = 0;
        // Widths from a cramped pane up to a full terminal: the live part
        // never fits one of them, and the metadata never fits all of them.
        for width in [5usize, 8, 16, 24, 40, 80, 120] {
            let text = status_lines(&state, width)[0].to_string();
            assert!(
                text.contains(SPINNER[0]),
                "the busy row must still exist at width {width}: {text:?}"
            );
            assert!(
                text.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c)),
                "a busy row may not be a bare spinner at width {width}: {text:?}"
            );
        }
    }

    #[test]
    fn approval_overlay_is_awaiting_user_without_spinner_even_if_busy() {
        use leveler_client_protocol::{ApprovalId, UiApprovalRequest};
        let mut state = test_state();
        state.status = RuntimeStatus::Busy;
        state.activity = Some("should not show as running".into());
        state.tick = 3;
        state.overlay = Some(crate::overlay::Overlay::Approval(Box::new(
            crate::overlay::ApprovalOverlay::new(UiApprovalRequest {
                grant: None,
                requires_human_consent: false,
                id: ApprovalId::new("a1"),
                tool: "run_command".into(),
                summary: "git push".into(),
                command: Some("git push".into()),
                risks: vec!["network".into()],
                reason_code: None,
                call_id: None,
                always_persists: true,
            }),
        )));
        assert_eq!(status_phase(&state), StatusPhase::AwaitingUser);
        let text = status_lines(&state, 120)[0].to_string();
        assert!(
            !text.contains(state.t().overlay_approval) && !text.contains("等待审批"),
            "the approval card is the wait; the strip must not repeat it: {text}"
        );
        for frame in SPINNER {
            assert!(
                !text.contains(frame),
                "must not paint busy spinner while awaiting approval: {text}"
            );
        }
        assert!(
            !text.contains("should not show as running"),
            "must not leak busy activity under approval: {text}"
        );
    }

    #[test]
    fn a_clarification_says_the_wait_once_and_only_in_the_card() {
        use leveler_client_protocol::{ClarificationId, UiClarificationRequest};
        let mut state = test_state();
        state.status = RuntimeStatus::Busy;
        state.activity = None;
        state.overlay = Some(crate::overlay::Overlay::Clarification(Box::new(
            crate::overlay::ClarificationOverlay::new(UiClarificationRequest::single(
                ClarificationId::new("c1"),
                "which branch?",
                vec!["main".into(), "dev".into()],
            )),
        )));
        assert_eq!(status_phase(&state), StatusPhase::AwaitingUser);
        let text = status_lines(&state, 120)[0].to_string();
        // The card carries the wait. The strip must not say it a second time —
        // which is why the copy it used to print is gone from the locale too —
        // and it must not imply the model is still working while the turn is
        // blocked on the user.
        assert!(
            !text.contains("等待") && !text.contains("waiting"),
            "the strip repeats the card's wait: {text}"
        );
        for frame in SPINNER {
            assert!(!text.contains(frame), "no spinner while awaiting: {text}");
        }
        assert_eq!(text.trim(), "", "otherwise an ordinary idle strip: {text}");

        // The strip owns no label here either: the activity of a pending
        // question IS the question (`询问 …`, taken from the call's arguments),
        // so printing it one row above the card is the reported duplication.
        state.activity = Some("询问 上一条「弹个窗户」你想让我开哪个？".into());
        let text = status_lines(&state, 120)[0].to_string();
        assert!(
            !text.contains("询问") && !text.contains("弹个窗户"),
            "the strip repeats the question: {text}"
        );
        assert_eq!(text.trim(), "", "{text}");
    }

    /// A reasoning model can spend 90+ seconds and thousands of tokens on a
    /// single round while emitting almost no visible text (measured: 95s,
    /// 6738 output tokens, 45 characters of answer). During that round the
    /// status line kept showing the PREVIOUS round's totals, so every number
    /// on screen was frozen and the turn looked hung. Live rounds must show
    /// live progress.
    #[test]
    fn streaming_reasoning_shows_live_progress_not_stale_totals() {
        let mut state = test_state();
        state.status = RuntimeStatus::Busy;
        // Previous round reported usage; without the fix this alone wins.
        state.token_input = 51_360;
        state.token_output = 633;
        // Current round is streaming reasoning and nothing else yet.
        state.transcript.append_thought(&"思考".repeat(400));
        let status = status_lines(&state, 160)[0].to_string();
        assert!(
            status.contains('~'),
            "a live round must show a live estimate, not only frozen totals: {status}"
        );
    }

    /// A command's duration is the command's. The turn clock belongs to an
    /// activity that has no clock of its own, and a command is not one: its
    /// heartbeat — and the row right above — already count it separately.
    ///
    /// R1 dogfood, 2026-09-16: `node --version` ran for 0.12s at turn elapsed
    /// 294s. Its own row read "运行中 · 0s" while the status line, in the same
    /// frame, read "执行命令 node --version · 4m 54s" — the turn's number on
    /// the command's label.
    #[test]
    fn a_command_is_never_given_the_turn_clock() {
        let mut state = test_state();
        state.status = RuntimeStatus::Busy;
        state.elapsed_secs = 294;
        crate::reducer::reduce(
            &mut state,
            crate::action::Action::Runtime(
                leveler_client_protocol::RuntimeEvent::ToolCallStarted {
                    id: leveler_client_protocol::ToolCallId::new("c1"),
                    name: "run_command".into(),
                    arguments: r#"{"program":"node","args":["--version"]}"#.into(),
                    parallel: false,
                    model_step: None,
                    answer_effect: None,
                },
            ),
        );
        let text = status_text(&state);
        assert!(
            text.contains("命令运行中") && !text.contains("node --version"),
            "{text}"
        );
        assert!(
            !text.contains("4m 54s"),
            "the turn's clock is not the command's: {text}"
        );
    }

    /// The other side of the same rule: a tool that has no clock of its own —
    /// a read — still reports the turn's, because that IS its only clock.
    #[test]
    fn a_read_still_reports_the_turn_clock() {
        let mut state = test_state();
        state.status = RuntimeStatus::Busy;
        state.elapsed_secs = 294;
        crate::reducer::reduce(
            &mut state,
            crate::action::Action::Runtime(
                leveler_client_protocol::RuntimeEvent::ToolCallStarted {
                    id: leveler_client_protocol::ToolCallId::new("r1"),
                    name: "read".into(),
                    arguments: r#"{"path":"a.rs"}"#.into(),
                    parallel: false,
                    model_step: None,
                    answer_effect: None,
                },
            ),
        );
        let text = status_text(&state);
        assert!(text.contains("读取文件 a.rs"), "{text}");
        assert!(text.contains("4m 54s"), "{text}");
    }

    /// Beta Product Closure, Phase B. A running command already carries its own
    /// elapsed in the activity label; appending the turn's elapsed printed two
    /// adjacent durations with nothing to tell them apart —
    /// "运行 cargo test --workspace · 2m 17s · 0s".
    #[test]
    fn a_running_command_shows_one_elapsed_not_two() {
        let mut state = test_state();
        state.status = RuntimeStatus::Busy;
        state.elapsed_secs = 0;
        crate::reducer::reduce(
            &mut state,
            crate::action::Action::Runtime(
                leveler_client_protocol::RuntimeEvent::CommandProgress {
                    label: "cargo test --workspace".into(),
                    elapsed_ms: 137_000,
                },
            ),
        );
        let text = status_text(&state);
        let durations = text
            .split(" · ")
            .filter(|p| {
                p.ends_with('s') && p.chars().next().is_some_and(|c| c.is_ascii_digit())
                    || p.contains("m ") && p.ends_with('s')
            })
            .count();
        assert_eq!(
            durations, 1,
            "one running command, one elapsed — got {durations} in: {text}"
        );
        assert!(
            text.contains("2m 17s"),
            "and it must be the command's: {text}"
        );
    }

    fn status_text(state: &AppState) -> String {
        status_lines(state, 120)
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// A turn blocked on `wait_task` is main execution state: the strip names
    /// the wait. The task itself no longer occupies a strip row — its summary
    /// lives in the input footer and its detail is reachable from the jobs
    /// list.
    #[test]
    fn status_strip_names_a_background_wait_without_a_task_row() {
        use crate::state::BackgroundTaskChrome;
        let mut state = test_state();
        state.live_animation = true;
        state.status = RuntimeStatus::Busy;
        state.elapsed_secs = 54;
        state.background_task_labels.insert(
            "bg-2".into(),
            BackgroundTaskChrome::running("cargo test --workspace", 10),
        );
        state.transcript.push_tool_started(
            leveler_client_protocol::ToolCallId::new("w1"),
            "wait_task".into(),
            serde_json::json!({ "task_id": "bg-2" }).to_string(),
            false,
            12,
            None,
            None,
        );
        state.activity = Some("等待任务".into());
        let text = status_text(&state);
        assert!(text.contains("等待后台任务"), "{text}");
        assert!(
            !text.contains("cargo test --workspace"),
            "the task row left the strip: {text}"
        );
        assert!(!text.contains('↗'), "the row affordance left too: {text}");
        assert!(text.contains(SPINNER[0]), "{text}");
        for line in text.lines() {
            if line.contains("等待任务") {
                assert!(line.contains("等待后台任务"), "{text}");
            }
        }
        assert!(!text.contains("可能卡住"), "{text}");
        assert!(!text.contains("最近活动"), "{text}");
    }

    /// A wait on a live background task is a RUNNING state, so its leading
    /// marker advances on the shared motion clock — the same time-based
    /// drumbeat as every other live surface. Only the marker may change: the
    /// label, the elapsed time and the row width stay fixed, so the strip
    /// cannot jump while the spinner turns.
    #[test]
    fn a_background_wait_spinner_animates_with_the_motion_clock() {
        use crate::state::BackgroundTaskChrome;
        let mut state = test_state();
        state.live_animation = true;
        state.status = RuntimeStatus::Busy;
        state.elapsed_secs = 50;
        state.background_task_labels.insert(
            "bg-2".into(),
            BackgroundTaskChrome::running("cargo test --workspace", 0),
        );
        state.transcript.push_tool_started(
            leveler_client_protocol::ToolCallId::new("w1"),
            "wait_task".into(),
            serde_json::json!({ "task_id": "bg-2" }).to_string(),
            false,
            0,
            None,
            None,
        );

        let mut frames = Vec::new();
        for ms in [0u64, 120, 240, 360, 480] {
            state.motion_clock = std::time::Duration::from_millis(ms);
            let line = busy_line(&state);
            let marker = line.chars().next().unwrap_or_default().to_string();
            assert!(
                SPINNER.contains(&marker.as_str()),
                "the wait marker must be a spinner frame at {ms}ms: {line:?}"
            );
            assert!(line.contains("等待后台任务"), "{line}");
            frames.push(line);
        }
        for pair in frames.windows(2) {
            assert_ne!(pair[0], pair[1], "the spinner must advance every tick");
            let rest = |line: &String| line.chars().skip(1).collect::<String>();
            assert_eq!(
                rest(&pair[0]),
                rest(&pair[1]),
                "only the running indicator may change: {pair:?}"
            );
            assert_eq!(
                UnicodeWidthStr::width(pair[0].as_str()),
                UnicodeWidthStr::width(pair[1].as_str()),
                "the row must not change width: {pair:?}"
            );
        }
    }

    /// Reduced motion keeps the fact and drops the animation: the static
    /// marker stays put across the same clock.
    #[test]
    fn a_background_wait_marker_is_static_when_motion_is_off() {
        use crate::state::BackgroundTaskChrome;
        let mut state = test_state();
        state.live_animation = false;
        state.status = RuntimeStatus::Busy;
        state.background_task_labels.insert(
            "bg-2".into(),
            BackgroundTaskChrome::running("cargo test --workspace", 0),
        );
        state.transcript.push_tool_started(
            leveler_client_protocol::ToolCallId::new("w1"),
            "wait_task".into(),
            serde_json::json!({ "task_id": "bg-2" }).to_string(),
            false,
            0,
            None,
            None,
        );

        let mut lines = Vec::new();
        for ms in [0u64, 120, 240] {
            state.motion_clock = std::time::Duration::from_millis(ms);
            lines.push(busy_line(&state));
        }
        assert!(lines[0].starts_with(WAIT_MARKER), "{:?}", lines[0]);
        assert_eq!(lines[0], lines[1]);
        assert_eq!(lines[1], lines[2]);
    }

    /// A terminal background task is not a running wait: once the runtime
    /// reports the exit, the row no longer claims it is waiting on it.
    #[test]
    fn a_terminal_background_task_leaves_the_running_wait() {
        use crate::state::BackgroundTaskChrome;
        let mut state = test_state();
        state.live_animation = true;
        state.status = RuntimeStatus::Busy;
        state.background_task_labels.insert(
            "bg-2".into(),
            BackgroundTaskChrome {
                ok: Some(true),
                exit_code: Some(0),
                ..BackgroundTaskChrome::running("cargo test --workspace", 0)
            },
        );
        state.transcript.push_tool_started(
            leveler_client_protocol::ToolCallId::new("w1"),
            "wait_task".into(),
            serde_json::json!({ "task_id": "bg-2" }).to_string(),
            false,
            0,
            None,
            None,
        );

        let text = status_text(&state);
        assert!(
            !text.contains("等待后台任务"),
            "a terminal task must not keep a running wait: {text}"
        );
    }

    #[test]
    fn status_strip_does_not_treat_background_as_a_main_wait() {
        use crate::state::BackgroundTaskChrome;
        let mut state = test_state();
        state.status = RuntimeStatus::Busy;
        state.activity = Some("正在汇总审计结果".into());
        state.background_task_labels.insert(
            "bg-1".into(),
            BackgroundTaskChrome::running("cargo test --workspace", 0),
        );
        let text = status_text(&state);
        assert!(text.contains("正在汇总审计结果"), "{text}");
        assert!(
            !text.contains("cargo test --workspace"),
            "a running background task never occupies a strip row: {text}"
        );
        assert!(!text.contains("等待后台任务"), "{text}");
    }

    #[test]
    fn active_child_team_owns_live_status_instead_of_repeating_above_the_composer() {
        let mut state = test_state();
        state.status = RuntimeStatus::Busy;
        for (id, name, task) in [
            ("c1", "Euclid", "摸清前台手工发单全链路"),
            ("c2", "Newton", "摸清后台目录规格编辑链路"),
        ] {
            state.team.apply_update(crate::multi_agent::ChildUpdate {
                id: id.into(),
                nickname: name.into(),
                role: "explorer".into(),
                done: false,
                ok: false,
                detail: task.into(),
                title: Some(task.into()),
                profile_id: None,
                agent_name: None,
                read_only: true,
                contribution: None,
                stop: None,
                limit: None,
                started_elapsed_secs: 0,
            });
        }

        let text = status_text(&state);
        assert!(
            text.trim().is_empty(),
            "team panel is the only live owner: {text}"
        );
    }

    /// A review's children are not Main's work. While Main is answering with a
    /// review running in the background, the roster reports the review and the
    /// strip still reports what Main itself is waiting on — otherwise the
    /// review silently takes over the only place Main's state was visible.
    #[test]
    fn a_background_review_does_not_take_over_mains_status_line() {
        let mut state = test_state();
        state.status = RuntimeStatus::Busy;
        let summary = leveler_client_protocol::UiReviewSummary {
            id: "review-1".into(),
            session_id: leveler_client_protocol::SessionId::new("s1"),
            focus: "检查支付模块".into(),
            scope: leveler_client_protocol::UiReviewScope::Workspace,
            model: "mock/m".into(),
            status: leveler_client_protocol::UiReviewStatus::Running,
            created_at: "2026-11-18T00:00:00Z".into(),
            finished_at: None,
            counts: leveler_client_protocol::UiReviewCounts::default(),
            conclusion: None,
            object_changed: false,
            modified_source: false,
            failure: None,
            stop_detail: None,
            usage: leveler_client_protocol::UiReviewUsage::default(),
            investigations: Vec::new(),
            report_source: leveler_client_protocol::UiReviewReportSource::Submitted,
            report_evidence_revision: 0,
            evidence_revision: 0,
            report_revision: 1,
            report_stale: false,
        };
        state.transcript.upsert_review(summary);
        for (id, role) in [("review-1", "reviewer"), ("inv-1", "investigator")] {
            state.team.apply_update(crate::multi_agent::ChildUpdate {
                id: id.into(),
                nickname: "Reviewer".into(),
                role: role.into(),
                done: false,
                ok: false,
                detail: "检查".into(),
                title: Some("当前工作区变更".into()),
                profile_id: None,
                agent_name: None,
                read_only: true,
                contribution: None,
                stop: None,
                limit: None,
                started_elapsed_secs: 0,
            });
        }
        state.transcript.note_review_progress(
            "review-1",
            Some("git_history".into()),
            None,
            vec![leveler_client_protocol::UiReviewInvestigation {
                id: "inv-1".into(),
                title: "租户隔离".into(),
                role: "investigator".into(),
                state: leveler_client_protocol::UiReviewInvestigationState::Running,
                objective: None,
                findings: 0,
                elapsed_ms: 0,
            }],
            74_000,
        );

        let text = status_text(&state);
        assert!(
            text.contains(state.t().waiting_model),
            "Main's own model wait stays on the strip: {text}"
        );
    }

    /// A background process outlives its turn. It stays reachable while Main is
    /// idle through the input footer's aggregated summary, not a strip row.
    #[test]
    fn an_idle_strip_keeps_background_out_of_the_strip_but_in_the_footer() {
        use crate::state::BackgroundTaskChrome;
        let mut state = test_state();
        state.status = RuntimeStatus::Idle;
        state.activity = None;
        state.elapsed_secs = 90;
        state.background_task_labels.insert(
            "bg-1".into(),
            BackgroundTaskChrome::running("npm run dev", 0),
        );
        state.background_task_labels.insert(
            "bg-2".into(),
            BackgroundTaskChrome {
                label: "cargo test --workspace".into(),
                started_elapsed_secs: 0,
                ok: Some(true),
                stopped: false,
                exit_code: Some(0),
                duration_ms: Some(1_000),
                pid: None,
                last_output_at: None,
                output: String::new(),
                unknown: false,
                lost: false,
                conflict: false,
                started_known: true,
                ready: None,
            },
        );
        let text = status_text(&state);
        assert!(!text.contains("npm run dev"), "{text}");
        assert!(!text.contains("cargo test --workspace"), "{text}");
        assert!(!text.contains('↗'), "{text}");
        assert!(!text.contains("等待后台任务"), "{text}");
        // Still reachable: the strip's own background cell reports the count
        // (the runtime line never names a task).
        assert_eq!(crate::activity::running_background_count(&state), 1);
    }

    /// A live retry is the one fact that must survive the busy status line:
    /// the generic "waiting for model" would hide it. The trailing number is
    /// the runtime's OWN announced delay, counted down from it.
    #[test]
    fn a_reconnect_owns_the_status_line_over_the_model_wait() {
        let mut state = test_state();
        state.status = RuntimeStatus::Busy;
        state.reconnecting = Some(crate::state::Reconnecting {
            attempt: 2,
            max_attempts: 10,
            delay: std::time::Duration::from_secs(4),
            retry_at: std::time::Instant::now() + std::time::Duration::from_secs(4),
            failure: None,
        });
        let text = status_text(&state);
        assert!(text.contains("模型服务暂时不可用 · 重试 2/10 · "), "{text}");
        assert!(text.contains('s'), "the countdown is shown: {text}");
        assert!(!text.contains("等待模型"), "{text}");
    }

    /// The brief "Recovered" confirmation owns the line after a retry
    /// attempt starts again, then yields to the normal streaming status.
    #[test]
    fn a_brief_reconnected_confirmation_yields_to_streaming() {
        let mut state = test_state();
        state.status = RuntimeStatus::Busy;
        state.reconnected_until =
            Some(std::time::Instant::now() + std::time::Duration::from_secs(3));
        assert!(status_text(&state).contains("已恢复"));

        // Once the confirmation window passes, the line is the normal pending
        // model status — a stale "Recovered" must not linger.
        state.reconnected_until =
            Some(std::time::Instant::now() - std::time::Duration::from_secs(1));
        assert!(!status_text(&state).contains("已恢复"));
    }
}
