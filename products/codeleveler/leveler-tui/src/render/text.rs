use std::ops::Range;

use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// Truncate a string to at most `max` display columns, adding an ellipsis.
/// Measures and cuts by DISPLAY WIDTH (CJK chars are 2 cells), never by char
/// count — otherwise wide text overflows its box and clobbers the right border.
pub(crate) fn truncate_display(s: &str, max: usize) -> String {
    // Neutralize control chars (a raw \r returns the cursor to column 0, \t
    // tab-expands) so a single-line summary built from arbitrary tool output
    // can't corrupt the row. Newlines and other C0 controls become spaces.
    use unicode_segmentation::UnicodeSegmentation;
    if max == 0 {
        return String::new();
    }
    let flat: String = s
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    if UnicodeWidthStr::width(flat.as_str()) <= max {
        return flat;
    }
    let budget = max.saturating_sub(1); // reserve a column for '…'
    let mut out = String::new();
    let mut w = 0;
    for ch in flat.graphemes(true) {
        let cw = UnicodeWidthStr::width(ch);
        if w + cw > budget {
            break;
        }
        out.push_str(ch);
        w += cw;
    }
    out.push('…');
    out
}

/// Make runtime/model-provided display text safe for a cell-based row.
///
/// C0 controls are flattened and Unicode directional overrides/isolates are
/// replaced: they are format characters, not `is_control`, and can visually
/// reorder a session title or a finding subject. One character in, one out, so
/// display width is unchanged.
pub(crate) fn sanitize_ui_text(s: &str) -> String {
    s.chars()
        .map(|ch| {
            if ch.is_control()
                || matches!(ch,
                    '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
            {
                ' '
            } else {
                ch
            }
        })
        .collect()
}

/// Make a raw line safe for cell-based TUI output: expand tabs (terminal tab
/// stops would desync the ratatui buffer) and neutralise other C0 controls
/// (`\r` etc. would rewind the cursor when printed by crossterm).
pub(crate) fn sanitize_terminal_line(s: &str) -> String {
    const TABSTOP: usize = 8;
    let mut out = String::with_capacity(s.len());
    let mut col = 0usize;
    for ch in s.chars() {
        if ch == '\t' {
            let spaces = TABSTOP - (col % TABSTOP);
            out.extend(std::iter::repeat_n(' ', spaces));
            col += spaces;
        } else if ch == '\n' || ch == '\r' || ch.is_control() {
            // Flatten — callers already split on newlines; a bare control must
            // not reach Print().
            out.push(' ');
            col += 1;
        } else {
            out.push(ch);
            col += UnicodeWidthChar::width(ch).unwrap_or(0);
        }
    }
    out
}

/// [`sanitize_terminal_line`] for multi-line text, preserving the `\n`
/// structure.
///
/// This is the input contract of the layout primitives that turn arbitrary
/// text into terminal cells. A `\t` kept in a `Line` becomes a real tab in a
/// `Cell`; the backend prints it verbatim and the terminal jumps to its next
/// tab stop while ratatui's cursor model advanced one column, so every cell
/// after it in the same diff run is painted where the buffer model does not
/// expect — later frames trust the buffer and cannot clean those cells up.
/// Other C0 controls are worse: `\r` rewinds the cursor, ESC starts an escape
/// sequence. Normalising here, before widths are measured and wrapping
/// happens, keeps measured width equal to printed width.
pub(crate) fn sanitize_terminal_text(s: &str) -> std::borrow::Cow<'_, str> {
    if !s
        .chars()
        .any(|c| c != '\n' && (c == '\t' || c.is_control()))
    {
        return std::borrow::Cow::Borrowed(s);
    }
    let mut out = String::with_capacity(s.len() + 8);
    for (index, line) in s.split('\n').enumerate() {
        if index > 0 {
            out.push('\n');
        }
        out.push_str(&sanitize_terminal_line(line));
    }
    std::borrow::Cow::Owned(out)
}

/// Width-aware wrap that preserves explicit newlines.
pub(crate) fn wrap(text: &str, width: usize) -> Vec<String> {
    wrap_with_joiners(text, width)
        .into_iter()
        .map(|(row, _)| row)
        .collect()
}

/// [`wrap`] plus, for each visual row, the source whitespace the wrapper
/// dropped at the preceding soft wrap.
///
/// `None` means "this row starts a new logical line". `Some("")` is a break
/// with no source character (CJK runs, overlong code). The joiner is recovered
/// from the original logical line rather than guessed, so copying rejoins the
/// row with exactly what the renderer removed.
pub(crate) fn wrap_with_joiners(text: &str, width: usize) -> Vec<(String, Option<String>)> {
    if text.is_empty() {
        return vec![(String::new(), None)];
    }
    let text = sanitize_terminal_text(text);
    let mut out = Vec::new();
    for logical in text.as_ref().split('\n') {
        if logical.is_empty() {
            out.push((String::new(), None));
            continue;
        }
        let pieces = textwrap::wrap(logical, width);
        let mut rest = logical;
        for (index, piece) in pieces.into_iter().enumerate() {
            let piece = piece.into_owned();
            let start = rest.find(piece.as_str()).unwrap_or(0);
            let joiner = if index == 0 {
                None
            } else {
                Some(rest[..start].to_string())
            };
            let end = start.saturating_add(piece.len()).min(rest.len());
            rest = &rest[end..];
            out.push((piece, joiner));
        }
    }
    out
}

/// Byte spans of the rows [`wrap_with_joiners`] paints, into the sanitized text.
///
/// A soft-wrap joiner is not part of either row. An empty logical line is an
/// empty span, so a chip can be hit on the row that actually draws it.
pub(crate) fn wrap_row_spans(
    text: &str,
    width: usize,
) -> (std::borrow::Cow<'_, str>, Vec<Range<usize>>) {
    let source = sanitize_terminal_text(text);
    let text = source.as_ref();
    if text.is_empty() {
        // One empty span: the row exists even when it draws no bytes.
        return (source, std::iter::once(0..0).collect());
    }
    let mut spans = Vec::new();
    let mut line_at = 0usize;
    for logical in text.split('\n') {
        if logical.is_empty() {
            spans.push(line_at..line_at);
        } else {
            let pieces = textwrap::wrap(logical, width);
            let mut rest = logical;
            let mut consumed = 0usize;
            for piece in pieces {
                let piece = piece.as_ref();
                let start = rest.find(piece).unwrap_or(0);
                let end = start.saturating_add(piece.len()).min(rest.len());
                spans.push((line_at + consumed + start)..(line_at + consumed + end));
                consumed += end;
                rest = &rest[end..];
            }
        }
        line_at += logical.len();
        if line_at < text.len() {
            line_at += 1;
        }
    }
    (source, spans)
}

/// Take a display-width prefix of at most `room` cells; return (piece, rest).
/// Used by the composer soft-wrap path so a long typed line becomes multiple
/// visual rows instead of overflowing the box.
pub(crate) fn take_display_prefix(text: &str, room: usize) -> (String, &str) {
    if room == 0 || text.is_empty() {
        return (String::new(), text);
    }
    let mut w = 0usize;
    let mut end = 0usize;
    for (i, ch) in text.char_indices() {
        let cw = UnicodeWidthChar::width(ch).unwrap_or(0);
        if w > 0 && w + cw > room {
            break;
        }
        if w == 0 && cw > room {
            // Force progress on an oversized glyph.
            end = i + ch.len_utf8();
            break;
        }
        w += cw;
        end = i + ch.len_utf8();
    }
    (text[..end].to_string(), &text[end..])
}

/// One row of a wrapped text buffer, and the caret's column on it.
pub(crate) struct TextRow {
    pub(crate) text: String,
    /// Display column of the caret within the painted row — the indent the
    /// caller supplies is already counted — when the caret is on this row.
    pub(crate) caret_col: Option<usize>,
    /// Byte range of `text` inside the buffer that was wrapped. The bounds are
    /// char boundaries, so a chip can be hit-tested against the row it paints.
    pub(crate) start_byte: usize,
    pub(crate) end_byte: usize,
}

/// Wrap a text buffer into display rows and map the caret onto its row.
///
/// Shared by the composer box and every other surface that shows a `Composer`:
/// an insertion point has to behave the same wherever the same editor is shown,
/// which means one wrapping rule and one caret rule. `first_indent` /
/// `cont_indent` are display widths — the caller paints its own prompt, so the
/// rows come back without it.
pub(crate) fn wrap_with_caret(
    buffer: &str,
    caret: (usize, usize),
    avail: usize,
    first_indent: usize,
    cont_indent: usize,
) -> (Vec<TextRow>, usize) {
    let (caret_line, caret_col) = caret;
    let mut rows: Vec<TextRow> = Vec::new();
    let mut caret_row = 0usize;
    let mut line_at = 0usize;
    for (index, line) in buffer.split('\n').enumerate() {
        let mut rest = line;
        let mut consumed = 0usize;
        let mut first = true;
        // At least one visual row per logical line (empty line still paints).
        loop {
            let indent = if index == 0 && first {
                first_indent
            } else {
                cont_indent
            };
            let room = avail.saturating_sub(indent).max(1);
            let start_col = UnicodeWidthStr::width(&line[..line.len() - rest.len()]);
            let piece_start = line_at + consumed;
            let (piece, next) = if rest.is_empty() && first {
                (String::new(), "")
            } else if rest.is_empty() {
                break;
            } else {
                take_display_prefix(rest, room)
            };
            let piece_end = piece_start + piece.len();
            consumed = piece_end - line_at;
            // Map the caret onto display columns [start_col, start_col + w].
            let piece_w = UnicodeWidthStr::width(piece.as_str());
            let col = if index == caret_line
                && caret_col >= start_col
                && caret_col <= start_col + piece_w
            {
                // A caret exactly on the wrap boundary with text remaining
                // belongs to the next row, where the rest of that line starts.
                if caret_col == start_col + piece_w && !next.is_empty() && piece_w >= room {
                    None
                } else {
                    Some(indent + caret_col - start_col)
                }
            } else {
                None
            };
            if col.is_some() {
                caret_row = rows.len();
            }
            rows.push(TextRow {
                text: piece,
                caret_col: col,
                start_byte: piece_start,
                end_byte: piece_end,
            });
            rest = next;
            first = false;
            if rest.is_empty() {
                break;
            }
        }
        line_at += line.len();
        if line_at < buffer.len() {
            // The `\n` that `split` dropped. It is not part of either row.
            line_at += 1;
        }
    }
    (rows, caret_row)
}

/// The slice of wrapped rows to paint, and the row the caret lands on inside
/// it: the last `max_rows`, scrolled just enough to keep the caret visible.
pub(crate) fn row_window(total: usize, caret_row: usize, max_rows: usize) -> (usize, usize) {
    let rows = total.clamp(1, max_rows.max(1));
    let scroll = total.saturating_sub(rows).min(caret_row);
    (scroll, rows)
}

/// Pad `s` on the right to `width` COLUMNS, not characters. A label column
/// built with `{:<10}` counts "运行时长" as 4 and "状态" as 2, so the values
/// beside them started two columns apart.
pub(crate) fn pad_display(s: &str, width: usize) -> String {
    let used = UnicodeWidthStr::width(s);
    let mut out = s.to_string();
    for _ in used..width {
        out.push(' ');
    }
    out
}

#[cfg(test)]
mod pad_tests {
    use super::pad_display;
    use unicode_width::UnicodeWidthStr;

    #[test]
    fn a_label_column_lines_up_across_scripts() {
        for label in ["状态", "运行时长", "退出码", "exit"] {
            assert_eq!(UnicodeWidthStr::width(pad_display(label, 12).as_str()), 12);
        }
    }

    #[test]
    fn a_label_wider_than_its_column_is_left_alone() {
        assert_eq!(pad_display("运行时长", 4), "运行时长");
    }
}

#[cfg(test)]
mod wrap_joiner_tests {
    use super::{wrap_row_spans, wrap_with_joiners};

    fn joined(text: &str, width: usize) -> String {
        let rows = wrap_with_joiners(text, width);
        let mut out = String::new();
        for (index, (row, joiner)) in rows.iter().enumerate() {
            if index > 0 {
                out.push_str(joiner.as_deref().unwrap_or("\n"));
            }
            out.push_str(row);
        }
        out
    }

    #[test]
    fn row_spans_are_the_bytes_each_painted_row_came_from() {
        for (text, width) in [
            ("[图片 #1] hello", 80usize),
            ("hello world again", 11),
            ("这是一段会被自动换行的中文文本", 4),
            ("a\n\nb", 10),
        ] {
            let (source, spans) = wrap_row_spans(text, width);
            let rows = wrap_with_joiners(source.as_ref(), width);
            assert_eq!(spans.len(), rows.len(), "{text:?}");
            for (span, (piece, _)) in spans.iter().zip(rows) {
                assert_eq!(&source[span.clone()], piece, "{text:?}");
            }
        }
    }

    #[test]
    fn a_word_wrap_keeps_its_space() {
        assert_eq!(joined("hello world again", 11), "hello world again");
    }

    #[test]
    fn a_cjk_wrap_adds_no_separator() {
        let text = "这是一段会被自动换行的中文文本";
        assert_eq!(joined(text, 4), text);
    }

    #[test]
    fn explicit_newlines_survive_with_blank_lines() {
        assert_eq!(joined("a\n\nb", 10), "a\n\nb");
    }

    /// Same contract as the markdown projection: rows handed to a Paragraph
    /// are terminal cells. A tab would be printed verbatim and desync the
    /// backend's cursor model; `\r` would rewind it.
    #[test]
    fn wrapped_rows_never_contain_control_cells() {
        for src in ["a\tb", "a\rb", "a\u{1b}[31mred", "x\n\tindent", "\tz"] {
            for (row, _) in wrap_with_joiners(src, 8) {
                assert!(
                    !row.chars().any(|c| c.is_control()),
                    "{src:?} wrapped to {row:?}, which carries a control cell"
                );
            }
        }
    }
}

#[cfg(test)]
mod wrap_tests {
    use super::{TextRow, row_window, wrap_with_caret};

    fn texts(rows: &[TextRow]) -> Vec<&str> {
        rows.iter().map(|row| row.text.as_str()).collect()
    }

    #[test]
    fn a_wrapped_line_keeps_its_caret_on_the_row_it_wrapped_to() {
        let (rows, caret_row) = wrap_with_caret("abcdef", (0, 5), 4, 0, 0);
        assert_eq!(texts(&rows), vec!["abcd", "ef"]);
        assert_eq!(caret_row, 1);
        assert_eq!(rows[1].caret_col, Some(1));
    }

    #[test]
    fn a_caret_on_the_wrap_boundary_moves_to_the_next_row() {
        // Column 4 is the end of the first row and there is more text, so the
        // caret belongs to the row the rest of the line starts on.
        let (rows, _) = wrap_with_caret("abcdef", (0, 4), 4, 0, 0);
        assert_eq!(rows[0].caret_col, None);
        assert_eq!(rows[1].caret_col, Some(0));
    }

    #[test]
    fn every_logical_line_paints_at_least_one_row() {
        let (rows, _) = wrap_with_caret("a\n\nb", (0, 0), 8, 0, 0);
        assert_eq!(texts(&rows), vec!["a", "", "b"]);
    }

    #[test]
    fn the_indent_is_counted_in_the_caret_column() {
        let (rows, _) = wrap_with_caret("abc", (0, 3), 8, 2, 2);
        assert_eq!(rows[0].text, "abc");
        assert_eq!(rows[0].caret_col, Some(5));
    }

    #[test]
    fn an_empty_buffer_still_has_one_row_with_a_caret() {
        let (rows, caret_row) = wrap_with_caret("", (0, 0), 8, 0, 0);
        assert_eq!(texts(&rows), vec![""]);
        assert_eq!(caret_row, 0);
        assert_eq!(rows[0].caret_col, Some(0));
    }

    #[test]
    fn the_window_follows_the_caret_past_the_cap() {
        let (rows, caret_row) = wrap_with_caret("a\nb\nc\nd\ne", (4, 0), 8, 0, 0);
        assert_eq!(rows.len(), 5);
        assert_eq!(row_window(rows.len(), caret_row, 3), (2, 3));
    }

    #[test]
    fn runtime_display_text_cannot_reorder_or_rewind_a_row() {
        assert_eq!(
            super::sanitize_ui_text("safe\u{202E}evil\tc\r"),
            "safe evil c "
        );
        assert_eq!(
            super::sanitize_ui_text("a\u{2066}b\u{2069}c"),
            "a b c",
            "isolates are format characters, not is_control"
        );
        assert_eq!(super::sanitize_ui_text("正常标题"), "正常标题");
    }

    #[test]
    fn a_window_never_scrolls_above_its_first_row() {
        assert_eq!(row_window(2, 0, 8), (0, 2));
        assert_eq!(row_window(0, 0, 8), (0, 1));
    }
}

#[cfg(test)]
mod display_boundary_tests {
    use super::*;
    #[test]
    fn keeps_whole_graphemes_inside_the_available_columns() {
        assert_eq!(truncate_display("ab", 0), "");
        assert_eq!(truncate_display("👩‍💻abcd", 3), "👩‍💻…");
        assert_eq!(truncate_display("👍🏽abc", 3), "👍🏽…");
    }
}
