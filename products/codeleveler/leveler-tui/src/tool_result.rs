//! Dedicated Conversation components for tool activity and completed output.
//!
//! A completed tool result is not agent prose: its status stays in Summary and
//! its raw preview is only rendered inside the collapsible Details section.

use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

use crate::i18n::{Locale, UiText};
use crate::render::{truncate_display, wrap};
use crate::theme::Theme;
use crate::transcript::{ToolCallBlock, ToolStatus};

/// Completed Tool Result component: Summary is always visible; Details owns
/// the raw tool output and is only emitted when the owning group is expanded.
pub(crate) fn result_lines(
    call: &ToolCallBlock,
    theme: &Theme,
    width: usize,
    expanded: bool,
    locale: Locale,
    t: &UiText,
) -> Vec<Line<'static>> {
    debug_assert_ne!(call.status, ToolStatus::Running);
    let parsed = ParsedOutput::from_call(call);
    let (glyph, color, status) = match call.status {
        ToolStatus::Ok => ("✓", theme.status.success, t.tool_status_succeeded),
        ToolStatus::Failed => ("✗", theme.status.error, t.tool_status_failed),
        ToolStatus::Cancelled => ("⊘", theme.text.muted, t.command_stopped),
        ToolStatus::Unknown => ("?", theme.status.warning, t.command_unknown),
        ToolStatus::Running => unreachable!("running calls use Tool Activity"),
    };
    let mut summary = format!("{status} · {}", tool_target(call, locale, t));
    if let Some(exit) = parsed.exit.as_deref() {
        summary.push_str(&format!(" · exit {exit}"));
    }
    if parsed.timed_out {
        summary.push_str(t.result_timeout);
    }
    if let Some(ms) = call.duration_ms.filter(|ms| *ms >= 100) {
        summary.push_str(&format!(" · {:.1}s", ms as f64 / 1000.0));
    }

    let mut out = vec![Line::from(vec![
        Span::styled(format!("{glyph} "), Style::default().fg(color)),
        Span::styled(
            truncate_display(&summary, width.saturating_sub(2)),
            Style::default().fg(theme.text.primary),
        ),
    ])];

    if parsed.content_lines == 0 {
        return out;
    }

    let disclosure = if expanded { "▾" } else { "▸" };
    out.push(Line::from(vec![
        Span::styled("  ", Style::default()),
        Span::styled(
            format!("{disclosure} {}", t.tool_details),
            Style::default()
                .fg(theme.text.secondary)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!(
                " · {}",
                t.tool_output_lines.replace(
                    "{}",
                    &if call
                        .preview
                        .as_deref()
                        .is_some_and(|p| p.trim_end().ends_with('\u{2026}'))
                    {
                        format!("{}+", parsed.content_lines)
                    } else {
                        parsed.content_lines.to_string()
                    }
                )
            ),
            Style::default().fg(theme.border.normal),
        ),
    ]));

    if expanded {
        append_details(&parsed, theme, width, t, &mut out);
    }
    out
}

fn tool_target(call: &ToolCallBlock, locale: Locale, t: &UiText) -> String {
    let action = crate::tool_cell::tool_action_label_for(&call.name, locale);
    let target = crate::tool_cell::tool_summary_pub(&call.name, &call.arguments, t)
        .replace("**", "")
        .replace('`', "");
    if target.is_empty() || target == "{}" {
        action
    } else {
        format!("{action} {target}")
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
struct ParsedOutput {
    exit: Option<String>,
    timed_out: bool,
    rows: Vec<DetailRow>,
    content_lines: usize,
}

#[derive(Debug, PartialEq, Eq)]
enum DetailRow {
    Section(String),
    Content(String),
}

impl ParsedOutput {
    fn from_call(call: &ToolCallBlock) -> Self {
        let Some(preview) = call.preview.as_deref().filter(|p| !p.trim().is_empty()) else {
            return Self::default();
        };
        if !matches!(
            call.name.as_str(),
            "command" | "run_command" | "shell_command"
        ) {
            let rows = preview
                .lines()
                .map(|line| DetailRow::Content(line.to_string()))
                .collect::<Vec<_>>();
            return Self {
                content_lines: rows.len(),
                rows,
                ..Self::default()
            };
        }

        let mut parsed = Self::default();
        for line in preview.lines() {
            if line == "[timed out]" {
                parsed.timed_out = true;
            } else if let Some(exit) = line.strip_prefix("exit: ") {
                parsed.exit = Some(exit.to_string());
            } else if let Some(section) = line
                .strip_prefix("--- ")
                .and_then(|line| line.strip_suffix(" ---"))
            {
                parsed.rows.push(DetailRow::Section(section.to_string()));
            } else {
                parsed.rows.push(DetailRow::Content(line.to_string()));
                parsed.content_lines += 1;
            }
        }
        parsed
    }
}

fn append_details(
    parsed: &ParsedOutput,
    theme: &Theme,
    width: usize,
    t: &UiText,
    out: &mut Vec<Line<'static>>,
) {
    const MAX_DETAIL_LINES: usize = 24;
    let inner = width.saturating_sub(6).max(1);
    let mut shown = 0usize;
    for row in &parsed.rows {
        match row {
            DetailRow::Section(label) => out.push(Line::from(Span::styled(
                format!("    {label}"),
                Style::default()
                    .fg(theme.border.normal)
                    .add_modifier(Modifier::BOLD),
            ))),
            DetailRow::Content(content) => {
                for line in wrap(content, inner) {
                    if shown == MAX_DETAIL_LINES {
                        break;
                    }
                    let base = Style::default().fg(theme.text.secondary);
                    let link = crate::url_link::link_style(theme.accent.primary);
                    let mut spans =
                        crate::url_link::spans_with_bare_urls(&format!("      {line}"), base, link);
                    out.push(Line::from(std::mem::take(&mut spans)));
                    shown += 1;
                }
                if shown == MAX_DETAIL_LINES {
                    break;
                }
            }
        }
    }
    if parsed.content_lines > shown {
        out.push(Line::from(Span::styled(
            format!(
                "      … {}",
                t.tool_output_lines
                    .replace("{}", &(parsed.content_lines - shown).to_string())
            ),
            Style::default().fg(theme.text.muted),
        )));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use leveler_client_protocol::ToolCallId;

    fn command(preview: &str) -> ToolCallBlock {
        ToolCallBlock {
            timing: None,
            exit_code: None,
            output: String::new(),
            output_truncated: false,
            expanded: false,
            stop: Default::default(),
            id: ToolCallId::new("command-1"),
            name: "run_command".into(),
            arguments: r#"{"program":"cargo","args":["test"]}"#.into(),
            status: ToolStatus::Ok,
            preview: Some(preview.into()),
            duration_ms: Some(1200),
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

    #[test]
    fn command_metadata_is_summary_not_detail_content() {
        let parsed = ParsedOutput::from_call(&command(
            "exit: 0\n--- stdout ---\nfirst\nsecond\n--- stderr ---\nwarning\n",
        ));
        assert_eq!(parsed.exit.as_deref(), Some("0"));
        assert_eq!(parsed.content_lines, 3);
        assert!(!parsed.rows.contains(&DetailRow::Content("exit: 0".into())));
    }
}
