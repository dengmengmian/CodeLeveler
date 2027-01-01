//! Markdown rendering for the transcript (spec §62).
//!
//! Completed messages reuse a width-agnostic [`MdDoc`]. Streaming updates still
//! parse the whole Markdown document to preserve nonlocal syntax; append-only
//! code blocks reuse completed-line highlighting and recompute their partial tail.
//! Width changes lay out the existing document without parsing or highlighting.

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::sync::{Arc, Mutex, OnceLock};

use pulldown_cmark::{Alignment, Event, HeadingLevel, Options, Parser, Tag, TagEnd};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use syntect::easy::HighlightLines;
use syntect::highlighting::{HighlightState, ThemeSet};
use syntect::parsing::{ParseState, SyntaxReference, SyntaxSet};
use syntect::util::LinesWithEndings;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

use crate::theme::Theme;

/// The Assistant presentation role supplied by the transcript. Markdown only
/// uses it to select the base prose color; its own semantic roles still win.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AssistantTone {
    /// The model's interim narration: process prose, one step down the ink
    /// ladder from the answer.
    Progress,
    /// The turn's answer: plain reading prose plus the lead paragraph and the
    /// accent markers that draw the eye to it.
    Final,
    /// Assistant prose with NO turn role — a surface that renders Markdown
    /// without a lifecycle classification (`/btw`'s answer). Exactly the
    /// answer tone minus the lead emphasis.
    #[default]
    Plain,
}

impl AssistantTone {
    /// The ink of ordinary body prose in this tone: an answer's body and
    /// unclassified reading prose are reading ink, interim narration is one
    /// step down. This is the ONE place the "progress is subordinate to the
    /// answer" hierarchy comes from, so a block's weight cannot drift between
    /// markdown elements.
    fn body_ink(self, theme: &Theme) -> Color {
        match self {
            Self::Final | Self::Plain => theme.text.primary,
            Self::Progress => theme.text.secondary,
        }
    }
}

/// A parsed markdown document, width-agnostic.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MdDoc {
    blocks: Vec<MdBlock>,
    /// An unmatched `**` can be closed by a later streaming delta and
    /// retroactively change every wrapped line in the final block.
    unclosed_strong: bool,
    /// The trailing Markdown block starts like a GFM table. Before its
    /// separator/rows are complete, pulldown-cmark may temporarily parse the
    /// header or current row as a paragraph; none of that block is safe to
    /// commit while streaming because the whole table can still reflow.
    streaming_table_tail: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum MdBlock {
    Heading {
        level: u8,
        spans: Vec<MdSpan>,
    },
    Paragraph(Vec<MdSpan>),
    Quote(Vec<MdSpan>),
    List {
        ordered: bool,
        items: Vec<Vec<MdSpan>>,
    },
    /// Syntax-highlighted code: per line, a run of `(rgb, text)`.
    /// `lang` is the fence language (e.g. `rust`, `diff`); `title` is an
    /// optional path header (`webhook.go:792`) from the fence info string.
    Code {
        lang: Option<String>,
        title: Option<String>,
        lines: Arc<HighlightedLines>,
    },
    /// A GFM table: a header row plus body rows, each cell a run of spans.
    /// `align` has one entry per column (from the separator row).
    Table {
        align: Vec<ColAlign>,
        header: Vec<Vec<MdSpan>>,
        rows: Vec<Vec<Vec<MdSpan>>>,
    },
    Rule,
}

/// Column alignment for GFM tables.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum ColAlign {
    #[default]
    None,
    Left,
    Center,
    Right,
}

impl From<Alignment> for ColAlign {
    fn from(a: Alignment) -> Self {
        match a {
            Alignment::None => ColAlign::None,
            Alignment::Left => ColAlign::Left,
            Alignment::Center => ColAlign::Center,
            Alignment::Right => ColAlign::Right,
        }
    }
}

/// An inline run with its markdown emphasis.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MdSpan {
    text: String,
    bold: bool,
    italic: bool,
    code: bool,
    /// When set, this span is a hyperlink; layout may emit OSC 8.
    link: Option<String>,
}

/// Render authored Markdown as readable, unwrapped text for reply copy.
/// Unlike the cell layout, this retains the parser's nesting and code spacing.
pub(crate) fn reply_plain_text(markdown: &str) -> String {
    fn separate(out: &mut String, lines: usize) {
        if !out.is_empty() {
            let trailing = out.bytes().rev().take_while(|byte| *byte == b'\n').count();
            out.extend(std::iter::repeat_n('\n', lines.saturating_sub(trailing)));
        }
    }

    let options =
        Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TABLES | Options::ENABLE_TASKLISTS;
    let mut out = String::with_capacity(markdown.len());
    let mut lists: Vec<Option<u64>> = Vec::new();
    let mut cells = 0;
    for event in Parser::new_ext(markdown, options) {
        match event {
            Event::Text(text) | Event::Code(text) | Event::Html(text) => out.push_str(&text),
            Event::SoftBreak | Event::HardBreak => out.push('\n'),
            Event::Start(Tag::List(first)) => {
                separate(&mut out, if lists.is_empty() { 2 } else { 1 });
                lists.push(first);
            }
            Event::End(TagEnd::List(_)) => {
                lists.pop();
                separate(&mut out, if lists.is_empty() { 2 } else { 1 });
            }
            Event::Start(Tag::Item) => {
                separate(&mut out, 1);
                out.extend(std::iter::repeat_n(' ', lists.len().saturating_sub(1) * 2));
                if let Some(Some(number)) = lists.last_mut() {
                    use std::fmt::Write as _;
                    let _ = write!(out, "{number}. ");
                    *number = number.saturating_add(1);
                } else {
                    out.push_str("• ");
                }
            }
            Event::End(TagEnd::Item) => separate(&mut out, 1),
            Event::TaskListMarker(checked) => out.push_str(if checked { "[x] " } else { "[ ] " }),
            Event::Start(Tag::TableHead | Tag::TableRow) => cells = 0,
            Event::Start(Tag::TableCell) => {
                if cells > 0 {
                    out.push('\t');
                }
                cells += 1;
            }
            Event::End(TagEnd::TableHead | TagEnd::TableRow) => out.push('\n'),
            Event::Start(Tag::CodeBlock(_) | Tag::BlockQuote(_) | Tag::Table(_))
            | Event::End(
                TagEnd::Heading(_) | TagEnd::CodeBlock | TagEnd::BlockQuote(_) | TagEnd::Table,
            )
            | Event::Rule => separate(&mut out, 2),
            Event::End(TagEnd::Paragraph) => {
                separate(&mut out, if lists.is_empty() { 2 } else { 1 })
            }
            _ => {}
        }
    }
    out.truncate(out.trim_end_matches('\n').len());
    out
}

impl MdDoc {
    /// Parse markdown text into a document (done once per completed message).
    pub fn parse(text: &str) -> Self {
        let started = crate::profile::start();
        let doc = Self::parse_inner(text);
        crate::profile::markdown_parse(started, text.len());
        doc
    }

    fn parse_inner(text: &str) -> Self {
        let mut opts = Options::empty();
        opts.insert(Options::ENABLE_STRIKETHROUGH);
        opts.insert(Options::ENABLE_TABLES);
        // The one owner of "model Markdown -> terminal cells": normalise tabs
        // and control characters BEFORE parsing and width measurement, so no
        // later stage can put a raw tab or escape sequence into a Cell. A tab
        // cell is printed verbatim by the backend while the terminal expands
        // it to its next tab stop, desyncing ratatui's cursor model for the
        // rest of that row (the reported ghosting).
        let text = crate::render::text::sanitize_terminal_text(text);
        let parser = Parser::new_ext(text.as_ref(), opts);

        let mut blocks: Vec<MdBlock> = Vec::new();
        let mut spans: Vec<MdSpan> = Vec::new();
        let mut bold = 0u32;
        let mut italic = 0u32;
        // Block context.
        let mut heading: Option<u8> = None;
        let mut in_quote = false;
        let mut list_ordered: Option<bool> = None;
        let mut list_items: Vec<Vec<MdSpan>> = Vec::new();
        let mut in_item = false;
        let mut code_lang: Option<String> = None;
        let mut code_title: Option<String> = None;
        let mut code_buf = String::new();
        let mut in_code = false;
        // Table context.
        let mut in_table_head = false;
        let mut table_align: Vec<ColAlign> = Vec::new();
        let mut table_header: Vec<Vec<MdSpan>> = Vec::new();
        let mut table_rows: Vec<Vec<Vec<MdSpan>>> = Vec::new();
        let mut table_row: Vec<Vec<MdSpan>> = Vec::new();
        // Link destination stack (nested links are rare; last wins for text).
        let mut link_url: Option<String> = None;

        let push_text =
            |spans: &mut Vec<MdSpan>, text: String, bold, italic, code, link: Option<String>| {
                if !text.is_empty() {
                    spans.push(MdSpan {
                        text,
                        bold,
                        italic,
                        code,
                        link,
                    });
                }
            };

        for event in parser {
            match event {
                Event::Start(Tag::Heading { level, .. }) => heading = Some(heading_level(level)),
                Event::End(TagEnd::Heading(_)) => {
                    blocks.push(MdBlock::Heading {
                        level: heading.take().unwrap_or(1),
                        spans: std::mem::take(&mut spans),
                    });
                }
                Event::Start(Tag::Paragraph) => {}
                Event::End(TagEnd::Paragraph) => {
                    let taken = std::mem::take(&mut spans);
                    if in_item {
                        list_items.push(taken);
                    } else if in_quote {
                        blocks.push(MdBlock::Quote(taken));
                    } else if !taken.is_empty() {
                        blocks.push(MdBlock::Paragraph(taken));
                    }
                }
                Event::Start(Tag::BlockQuote(_)) => in_quote = true,
                Event::End(TagEnd::BlockQuote(_)) => in_quote = false,
                Event::Start(Tag::List(first)) => {
                    list_ordered = Some(first.is_some());
                    list_items.clear();
                }
                Event::End(TagEnd::List(_)) => {
                    blocks.push(MdBlock::List {
                        ordered: list_ordered.take().unwrap_or(false),
                        items: std::mem::take(&mut list_items),
                    });
                }
                Event::Start(Tag::Item) => in_item = true,
                Event::End(TagEnd::Item) => {
                    // Loose lists emit paragraphs; tight lists emit text directly.
                    if !spans.is_empty() {
                        list_items.push(std::mem::take(&mut spans));
                    }
                    in_item = false;
                }
                Event::Start(Tag::CodeBlock(kind)) => {
                    in_code = true;
                    code_buf.clear();
                    code_title = None;
                    match kind {
                        pulldown_cmark::CodeBlockKind::Fenced(info) if !info.is_empty() => {
                            let meta = crate::code_block::parse_fence_info(&info);
                            code_lang = meta.lang;
                            code_title = meta.title;
                        }
                        _ => {
                            code_lang = None;
                        }
                    }
                }
                Event::End(TagEnd::CodeBlock) => {
                    in_code = false;
                    let lang = code_lang.take();
                    let title = code_title.take();
                    // A fence titled with a file path is still code even when
                    // its info string carries no language tag.
                    let lang = match (lang, title.as_deref()) {
                        (Some(lang), _) => Some(lang),
                        (None, Some(path)) => {
                            Some(syntax_name_for_path(path).unwrap_or_else(|| "Bash".to_string()))
                        }
                        (None, None) => None,
                    };
                    let lines = if lang.as_deref() == Some("diff") {
                        Arc::new(
                            highlight_diff(&code_buf)
                                .into_iter()
                                .map(Arc::new)
                                .collect(),
                        )
                    } else {
                        highlight_code_cached(&code_buf, lang.as_deref())
                    };
                    blocks.push(MdBlock::Code { lang, title, lines });
                }
                Event::Start(Tag::Table(alignments)) => {
                    table_header.clear();
                    table_rows.clear();
                    table_align = alignments.into_iter().map(ColAlign::from).collect();
                }
                Event::End(TagEnd::Table) => {
                    blocks.push(MdBlock::Table {
                        align: std::mem::take(&mut table_align),
                        header: std::mem::take(&mut table_header),
                        rows: std::mem::take(&mut table_rows),
                    });
                }
                Event::Start(Tag::TableHead) => in_table_head = true,
                Event::End(TagEnd::TableHead) => {
                    in_table_head = false;
                    table_header = std::mem::take(&mut table_row);
                }
                Event::Start(Tag::TableRow) => table_row.clear(),
                Event::End(TagEnd::TableRow) if !in_table_head => {
                    table_rows.push(std::mem::take(&mut table_row));
                }
                Event::Start(Tag::TableCell) => {}
                Event::End(TagEnd::TableCell) => {
                    table_row.push(std::mem::take(&mut spans));
                }
                Event::Start(Tag::Strong) => bold += 1,
                Event::End(TagEnd::Strong) => bold = bold.saturating_sub(1),
                Event::Start(Tag::Emphasis) => italic += 1,
                Event::End(TagEnd::Emphasis) => italic = italic.saturating_sub(1),
                Event::Start(Tag::Link { dest_url, .. }) => {
                    link_url = Some(dest_url.into_string());
                }
                Event::End(TagEnd::Link) => {
                    link_url = None;
                }
                Event::Text(t) => {
                    if in_code {
                        code_buf.push_str(&t);
                    } else {
                        push_text(
                            &mut spans,
                            t.into_string(),
                            bold > 0,
                            italic > 0,
                            false,
                            link_url.clone(),
                        );
                    }
                }
                Event::Code(t) => push_text(
                    &mut spans,
                    t.into_string(),
                    bold > 0,
                    italic > 0,
                    true,
                    link_url.clone(),
                ),
                Event::SoftBreak | Event::HardBreak => push_text(
                    &mut spans,
                    "\n".to_string(),
                    bold > 0,
                    italic > 0,
                    false,
                    None,
                ),
                Event::Rule => blocks.push(MdBlock::Rule),
                _ => {}
            }
        }
        // Any trailing inline content.
        if !spans.is_empty() {
            blocks.push(MdBlock::Paragraph(spans));
        }

        MdDoc {
            blocks,
            unclosed_strong: !text.match_indices("**").count().is_multiple_of(2),
            streaming_table_tail: trailing_block_may_be_table(text.as_ref()),
        }
    }

    /// Build a document from blocks that are already parsed.
    ///
    /// Used to lay out a committed prefix once, so the next frame can copy its
    /// rows. `unclosed_strong` and `streaming_table_tail` are `false` because a
    /// committed prefix contains only settled blocks by construction.
    pub(crate) fn with_blocks(blocks: Vec<MdBlock>) -> Self {
        Self {
            blocks,
            unclosed_strong: false,
            streaming_table_tail: false,
        }
    }

    /// Parse `text` for a streaming message that already committed `prefix`.
    ///
    /// `prefix.text_len` must be a block boundary in `text` (see
    /// [`Self::streaming_block_prefix`]); only `text[prefix.text_len..]` is
    /// parsed and its blocks are spliced after the committed ones, which is the
    /// same document re-parsing the whole text would have produced.
    ///
    /// Returns `None` when the cached prefix does not describe this text — the
    /// caller then parses in full, as before.
    ///
    /// Correctness rests on a completed block being independent of the text
    /// after it: pulldown-cmark closes a block at a blank line, so appending
    /// more source cannot reshape an earlier block. The two constructs that
    /// break that rule (an unmatched `**` and a still-forming table) are never
    /// committed — `streaming_block_prefix` only advances past blocks that are
    /// already settled.
    pub(crate) fn parse_after(
        text: &str,
        prefix: &crate::transcript::StreamPrefix,
    ) -> Option<Self> {
        let offset = prefix.text_len;
        if offset == 0 || offset > text.len() || !text.is_char_boundary(offset) {
            return None;
        }
        let mut doc = Self::parse_inner(&text[offset..]);
        let mut blocks = prefix.blocks.clone();
        blocks.append(&mut doc.blocks);
        Some(Self {
            blocks,
            unclosed_strong: doc.unclosed_strong,
            streaming_table_tail: doc.streaming_table_tail,
        })
    }

    /// The completed leading blocks of this document and the source prefix they
    /// cover, for a still-streaming message.
    ///
    /// Only blank-line-delimited blocks are candidates: the last block is still
    /// growing, and neither an unmatched `**` nor a forming table may be
    /// committed. `None` means nothing is safe to commit yet.
    pub(crate) fn streaming_block_prefix(
        &self,
        text: &str,
    ) -> Option<crate::transcript::StreamPrefix> {
        if self.unclosed_strong || self.streaming_table_tail || self.blocks.len() < 2 {
            return None;
        }
        // Source offset just past the last blank line: everything before it is
        // a set of closed blocks.
        let boundary = text.rfind("\n\n")?;
        let text_len = boundary + 2;
        if text_len == 0 || !text.is_char_boundary(text_len) {
            return None;
        }
        let committed = Self::parse_inner(&text[..text_len]);
        if committed.unclosed_strong || committed.streaming_table_tail {
            return None;
        }
        // The committed prefix must close the same blocks the full parse saw at
        // that position, else the boundary was not a real block break.
        if committed.blocks.is_empty() {
            return None;
        }
        Some(crate::transcript::StreamPrefix {
            wrap_width: 0,
            text_len,
            blocks: committed.blocks,
            render: None,
        })
    }

    /// Lay the document out to `width` columns with theme colors as primary
    /// reading prose.
    ///
    /// A surface that has a lifecycle classification (the transcript, from
    /// event order) passes its tone through
    /// [`Self::to_lines_split_with_tone`] instead; this entry point is for
    /// assistant prose that IS the reading content by construction.
    pub fn to_lines(&self, width: usize, theme: &Theme) -> Vec<Line<'static>> {
        self.to_lines_split(width, theme).0
    }

    /// Lay out Assistant Markdown with the transcript-supplied presentation
    /// role. This changes only base prose; headings, code, links and other
    /// Markdown semantics retain their dedicated styles.
    pub fn to_lines_split_with_tone(
        &self,
        width: usize,
        theme: &Theme,
        tone: AssistantTone,
    ) -> (Vec<Line<'static>>, usize) {
        let (lines, _, stable) = self.to_lines_with_copy(width, theme, tone);
        (lines, stable)
    }

    /// Lay out only the blocks this document added after `prefix.blocks`.
    ///
    /// `prefix` must be the render of exactly the leading `prefix.blocks.len()`
    /// blocks of `self`, at this width, theme and tone (`MdDoc::parse_after`
    /// guarantees the block split). Those rows are copied instead of rebuilt;
    /// wrapping is what dominates a streaming frame, so this is where the
    /// quadratic cost actually goes.
    ///
    /// Returns `None` when the cached render does not describe this layout, and
    /// the caller falls back to a full pass.
    pub(crate) fn to_lines_with_copy_reusing(
        &self,
        width: usize,
        theme: &Theme,
        tone: AssistantTone,
        prefix: &crate::transcript::StreamPrefix,
    ) -> Option<(Vec<Line<'static>>, Vec<crate::selection::PlainRow>, usize)> {
        let width = width.max(1);
        let render = prefix.render.as_ref()?;
        if render.render_width != width
            || render.render_theme != theme.id
            || render.tone != tone
            || self.blocks.len() < prefix.blocks.len()
        {
            return None;
        }
        let committed = prefix.blocks.len();
        if committed == 0 {
            return None;
        }
        let mut out = render.lines.clone();
        let mut copy = render.copy.clone();
        if out.len() != copy.len() {
            return None;
        }
        // The fresh tail continues the same blank-line separation a full pass
        // emits between blocks.
        let mut last_block_start = out.len();
        let mut tail_starts = Vec::with_capacity(self.blocks.len() - committed);
        let mut lead_pending = tone == AssistantTone::Final;
        // The lead rule is positional: a full pass would have consumed it in the
        // committed blocks, so replay the same decision over them.
        for block in &self.blocks[..committed] {
            if lead_pending
                && matches!(block, MdBlock::Paragraph(spans)
                    if spans.iter().any(|span| !span.text.trim().is_empty()))
            {
                lead_pending = false;
            }
        }
        for block in &self.blocks[committed..] {
            out.push(Line::from(""));
            copy.push(crate::selection::PlainRow::default());
            last_block_start = out.len();
            tail_starts.push(last_block_start);
            let lead = lead_pending
                && matches!(block, MdBlock::Paragraph(spans)
                    if spans.iter().any(|span| !span.text.trim().is_empty()));
            if lead {
                lead_pending = false;
            }
            render_block(block, width, theme, tone, lead, &mut out, &mut copy);
        }
        // Everything committed is final; the live tail behaves as a full pass.
        let stable = if self.streaming_table_tail {
            let tail_len = self.blocks.len() - committed;
            if tail_len >= 2 {
                tail_starts[tail_len - 2]
            } else {
                render.lines.len()
            }
        } else if self.unclosed_strong {
            last_block_start
        } else {
            match self.blocks.last() {
                None => 0,
                Some(MdBlock::Table { .. }) => last_block_start,
                Some(_) => out.len().saturating_sub(1),
            }
        };
        Some((out, copy, stable))
    }

    /// Lay out the document and, in the same pass, the semantic copy policy
    /// for every painted row. Renderers own this mapping: copy never inspects
    /// the text to guess what was decoration.
    pub fn to_lines_with_copy(
        &self,
        width: usize,
        theme: &Theme,
        tone: AssistantTone,
    ) -> (Vec<Line<'static>>, Vec<crate::selection::PlainRow>, usize) {
        self.to_lines_split_with_copy_inner(width, theme, tone)
    }

    /// Flatten parsed Markdown into readable plain text for compact UI chrome.
    /// Syntax markers are discarded rather than leaked as literal `**`/`##`.
    pub fn plain_text(&self) -> String {
        fn spans_text(spans: &[MdSpan]) -> String {
            spans.iter().map(|span| span.text.as_str()).collect()
        }

        let mut parts = Vec::new();
        for block in &self.blocks {
            match block {
                MdBlock::Heading { spans, .. }
                | MdBlock::Paragraph(spans)
                | MdBlock::Quote(spans) => parts.push(spans_text(spans)),
                MdBlock::List { items, .. } => {
                    parts.extend(items.iter().map(|item| spans_text(item)));
                }
                MdBlock::Code { lines, .. } => {
                    for line in lines.iter() {
                        parts.push(line.iter().map(|(_, text)| text.as_str()).collect());
                    }
                }
                MdBlock::Table { header, rows, .. } => {
                    parts.extend(header.iter().map(|cell| spans_text(cell)));
                    for row in rows {
                        parts.extend(row.iter().map(|cell| spans_text(cell)));
                    }
                }
                MdBlock::Rule => {}
            }
        }
        parts
            .join(" ")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// Like [`to_lines`], but also returns the index at which the LAST block's
    /// lines begin. Everything before that index belongs to fully-received
    /// (stable) blocks and is safe to commit to scrollback during streaming; the
    /// tail (the last, possibly-still-growing block) should stay in the live
    /// region. For an empty doc the split index is 0.
    pub fn to_lines_split(&self, width: usize, theme: &Theme) -> (Vec<Line<'static>>, usize) {
        self.to_lines_split_with_tone(width, theme, AssistantTone::Plain)
    }

    fn to_lines_split_with_copy_inner(
        &self,
        width: usize,
        theme: &Theme,
        tone: AssistantTone,
    ) -> (Vec<Line<'static>>, Vec<crate::selection::PlainRow>, usize) {
        let width = width.max(1);
        let mut out: Vec<Line<'static>> = Vec::new();
        let mut copy: Vec<crate::selection::PlainRow> = Vec::new();
        let mut last_block_start = 0;
        let mut block_starts = Vec::with_capacity(self.blocks.len());
        // A final answer's OPENING paragraph is its one-line conclusion, so the
        // first non-empty `Paragraph` becomes the lead — whether or not a
        // heading precedes it. This is structural (block type + position), never
        // text matching: nothing here reads the words.
        let mut lead_pending = tone == AssistantTone::Final;
        for (i, block) in self.blocks.iter().enumerate() {
            if i > 0 {
                out.push(Line::from(""));
                // A block boundary is a real paragraph break in the source.
                copy.push(crate::selection::PlainRow::default());
            }
            last_block_start = out.len();
            block_starts.push(last_block_start);
            let lead = lead_pending
                && matches!(block, MdBlock::Paragraph(spans)
                    if spans.iter().any(|span| !span.text.trim().is_empty()));
            if lead {
                lead_pending = false;
            }
            render_block(block, width, theme, tone, lead, &mut out, &mut copy);
        }
        // Within the LAST (still-streaming) block, greedy wrapping normally
        // leaves only the final display line mutable. An unmatched strong
        // delimiter can restyle the whole block when its closer arrives, and a
        // table can reflow every column as rows arrive, so both stay fully live.
        let stable = if self.streaming_table_tail {
            let unstable_block = match self.blocks.as_slice() {
                [.., MdBlock::Table { .. }, _] => self.blocks.len() - 2,
                [] => return (out, copy, 0),
                _ => self.blocks.len() - 1,
            };
            block_starts[unstable_block]
        } else if self.unclosed_strong {
            last_block_start
        } else {
            match self.blocks.last() {
                None => 0,
                Some(MdBlock::Table { .. }) => last_block_start,
                Some(_) => out.len().saturating_sub(1),
            }
        };
        (out, copy, stable)
    }
}

/// Whether the final blank-line-delimited Markdown block can still become or
/// extend a GFM table. A header row followed by a partial separator is parsed
/// as an ordinary paragraph until enough `-` characters arrive, so detection
/// must use the source text rather than only the parsed block type.
fn trailing_block_may_be_table(text: &str) -> bool {
    let tail = text.rsplit("\n\n").next().unwrap_or(text);
    let mut lines = tail.lines();
    let Some(header) = lines.next() else {
        return false;
    };
    if !header.contains('|') {
        return false;
    }
    let Some(separator) = lines.next() else {
        return true;
    };
    !separator.is_empty()
        && separator
            .chars()
            .all(|ch| ch.is_whitespace() || matches!(ch, '|' | '-' | ':'))
}

/// Render a single markdown block into styled lines.
fn render_block(
    block: &MdBlock,
    width: usize,
    theme: &Theme,
    tone: AssistantTone,
    // This paragraph is the final answer's lead (opening conclusion).
    lead: bool,
    out: &mut Vec<Line<'static>>,
    copy: &mut Vec<crate::selection::PlainRow>,
) {
    {
        match block {
            MdBlock::Heading { level, spans } => {
                // Render as a styled heading (no literal "#" markers). H1/H2
                // use the readable accent across the whole heading and get a
                // leading bar, so long answers remain easy to scan. H3 uses
                // the quieter primary accent without the bar; deeper headings
                // stay primary text to avoid painting every subsection.
                let color = if *level <= 2 {
                    theme.accent.secondary
                } else if *level == 3 {
                    theme.accent.primary
                } else {
                    theme.text.primary
                };
                let style = Style::default().fg(color).add_modifier(Modifier::BOLD);
                let mut heading = Vec::new();
                let bar = *level <= 2;
                if bar {
                    heading.push(MdSpan {
                        text: "▎".to_string(),
                        bold: true,
                        italic: false,
                        code: false,
                        link: None,
                    });
                }
                heading.extend(spans.iter().cloned());
                let heading_prefix = format!("{} ", "#".repeat(usize::from(*level)));
                let (lines, joiners) = wrap_spans_with_joiners(&heading, width, theme, style, None);
                for (index, (line, joiner)) in lines.into_iter().zip(joiners).enumerate() {
                    out.push(line);
                    copy.push(crate::selection::PlainRow {
                        // The scan bar is only painted on the first row.
                        indent: u16::from(bar && index == 0),
                        prefix: joiner
                            .is_none()
                            .then(|| heading_prefix.clone().into_boxed_str()),
                        joiner: joiner.map(String::into_boxed_str),
                        ..Default::default()
                    });
                }
            }
            MdBlock::Paragraph(spans) => {
                // The opening paragraph carries the answer's conclusion and is
                // the ONLY prose that gets its own ink; every later paragraph is
                // ordinary body. Explicit fg so a bare-URL accent always
                // contrasts (never rely on the terminal default).
                let style = if lead {
                    // The conclusion keeps its own ink; headings, emphasis and
                    // code carry the weight. Body text stays regular so a long
                    // answer reads as prose rather than as one long highlight.
                    Style::default().fg(theme.text.final_lead)
                } else {
                    Style::default().fg(tone.body_ink(theme))
                };
                let (lines, joiners) =
                    wrap_spans_with_joiners(spans, width, theme, style, Some(theme.text.strong));
                for (line, joiner) in lines.into_iter().zip(joiners) {
                    out.push(line);
                    copy.push(crate::selection::PlainRow {
                        joiner: joiner.map(String::into_boxed_str),
                        ..Default::default()
                    });
                }
            }
            MdBlock::Quote(spans) => {
                let inner = width.saturating_sub(2).max(1);
                let (lines, joiners) = wrap_spans_with_joiners(
                    spans,
                    inner,
                    theme,
                    Style::default().fg(theme.text.secondary),
                    Some(theme.text.strong),
                );
                for (line, joiner) in lines.into_iter().zip(joiners) {
                    let mut spans =
                        vec![Span::styled("▌ ", Style::default().fg(theme.border.normal))];
                    spans.extend(line.spans);
                    out.push(Line::from(spans));
                    copy.push(crate::selection::PlainRow {
                        indent: 2,
                        prefix: joiner.is_none().then(|| "> ".to_string().into_boxed_str()),
                        joiner: joiner.map(String::into_boxed_str),
                        ..Default::default()
                    });
                }
            }
            MdBlock::List { ordered, items } => {
                // The marker is the scan point; the item text stays body ink so
                // a list reads as a list, not as a block of accent color. Only a
                // final answer lifts its markers — progress lists are unchanged.
                let marker_color = match tone {
                    AssistantTone::Final => theme.accent.secondary,
                    AssistantTone::Progress | AssistantTone::Plain => tone.body_ink(theme),
                };
                let marker_style = Style::default().fg(marker_color);
                let body_style = Style::default().fg(tone.body_ink(theme));
                for (n, item) in items.iter().enumerate() {
                    let marker = if *ordered {
                        format!("{}. ", n + 1)
                    } else {
                        "• ".to_string()
                    };
                    let marker_width = marker.width();
                    let indent = " ".repeat(marker_width);
                    let inner = width.saturating_sub(marker_width).max(1);
                    let (wrapped, joiners) = wrap_spans_with_joiners(
                        item,
                        inner,
                        theme,
                        body_style,
                        Some(theme.text.strong),
                    );
                    // Unordered items paste as a Markdown bullet; `•` is a
                    // painted glyph, not a Markdown marker.
                    let semantic = if *ordered {
                        marker.clone()
                    } else {
                        "- ".to_string()
                    };
                    for (li, (line, joiner)) in wrapped.into_iter().zip(joiners).enumerate() {
                        let lead = if li == 0 {
                            marker.clone()
                        } else {
                            indent.clone()
                        };
                        let mut spans = vec![Span::styled(lead, marker_style)];
                        spans.extend(line.spans);
                        out.push(Line::from(spans));
                        copy.push(crate::selection::PlainRow {
                            indent: marker_width as u16,
                            prefix: (li == 0).then(|| semantic.clone().into_boxed_str()),
                            joiner: joiner.map(String::into_boxed_str),
                            ..Default::default()
                        });
                    }
                }
            }
            MdBlock::Code { lang, title, lines } => {
                let avail = width.saturating_sub(2).max(1);
                // Diff is comparison UI — never reuse CodeBlock chrome.
                if lang.as_deref() == Some("diff") {
                    let src: String = lines
                        .iter()
                        .map(|segs| segs.iter().map(|(_, t)| t.as_str()).collect::<String>())
                        .collect::<Vec<_>>()
                        .join("\n");
                    let (rendered, rows) = crate::diff_view::render_diff_fence_with_copy(
                        &src,
                        title.as_deref(),
                        width,
                        theme,
                    );
                    out.extend(rendered);
                    copy.extend(rows);
                } else {
                    // Short code = inline; long/file = light container (no solid fill).
                    let (rendered, rows) = crate::code_block::code_block_with_copy(
                        title.as_deref(),
                        lang.as_deref(),
                        lines.len(),
                        width,
                        theme,
                        |idx| wrap_code_line(&lines[idx], avail, theme),
                    );
                    out.extend(rendered);
                    copy.extend(rows);
                }
            }
            MdBlock::Table {
                align,
                header,
                rows,
            } => {
                let (rendered, layout) = table_lines_with_copy(header, rows, align, width, theme);
                out.extend(rendered);
                copy.extend(layout);
            }
            MdBlock::Rule => {
                out.push(Line::from(Span::styled(
                    "─".repeat(width.min(40)),
                    Style::default().fg(theme.border.normal),
                )));
                copy.push(crate::selection::PlainRow {
                    skip: true,
                    ..Default::default()
                });
            }
        }
    }
}

fn heading_level(level: HeadingLevel) -> u8 {
    match level {
        HeadingLevel::H1 => 1,
        HeadingLevel::H2 => 2,
        HeadingLevel::H3 => 3,
        HeadingLevel::H4 => 4,
        HeadingLevel::H5 => 5,
        HeadingLevel::H6 => 6,
    }
}

/// Hard-wrap one syntax-highlighted code line (no background fill).
fn wrap_code_line(
    segments: &[((u8, u8, u8), String)],
    avail: usize,
    theme: &Theme,
) -> Vec<Vec<Span<'static>>> {
    wrap_code_runs(segments, avail, |rgb| {
        crate::code_block::code_style(rgb, theme)
    })
}

/// Hard-wrap one run of syntax-colored text at `avail` display cells.
///
/// `style_of` decides what a syntect RGB becomes, so a caller that owns its
/// own ink family (a diff's added/removed direction) shares the wrapping and
/// grapheme-width rules instead of re-implementing them.
pub(crate) fn wrap_code_runs(
    segments: &[((u8, u8, u8), String)],
    avail: usize,
    style_of: impl Fn((u8, u8, u8)) -> Style,
) -> Vec<Vec<Span<'static>>> {
    let styled: Vec<(Style, String)> = segments
        .iter()
        .map(|(rgb, text)| (style_of(*rgb), text.clone()))
        .collect();
    wrap_styled_runs(&styled, avail)
}

/// Hard-wrap already-styled runs at `avail` display cells.
///
/// This is the one wrapping loop: a diff that decorates parts of a line (an
/// inline change band) must break at exactly the same cells as ordinary code,
/// including wide CJK and emoji graphemes.
pub(crate) fn wrap_styled_runs(
    segments: &[(Style, String)],
    avail: usize,
) -> Vec<Vec<Span<'static>>> {
    let avail = avail.max(1);
    let mut rows: Vec<Vec<Span<'static>>> = Vec::new();
    let mut row: Vec<Span<'static>> = Vec::new();
    let mut w = 0usize;
    let mut cur_style: Option<Style> = None;
    let mut cur_text = String::new();
    let flush_span = |row: &mut Vec<Span<'static>>, style: Style, text: &mut String| {
        if text.is_empty() {
            return;
        }
        row.push(Span::styled(std::mem::take(text), style));
    };
    for (style, text) in segments {
        for g in text.graphemes(true) {
            let gw = grapheme_width(g).max(1);
            if w + gw > avail && w > 0 {
                if let Some(style) = cur_style {
                    flush_span(&mut row, style, &mut cur_text);
                }
                rows.push(std::mem::take(&mut row));
                w = 0;
                cur_style = None;
            }
            if cur_style != Some(*style) {
                if let Some(style) = cur_style {
                    flush_span(&mut row, style, &mut cur_text);
                }
                cur_style = Some(*style);
            }
            cur_text.push_str(g);
            w += gw;
        }
    }
    if let Some(style) = cur_style {
        flush_span(&mut row, style, &mut cur_text);
    }
    if !row.is_empty() || rows.is_empty() {
        rows.push(row);
    }
    rows
}

/// Keep raw lines for DiffView (styling applied at render time).
fn highlight_diff(src: &str) -> Vec<Vec<((u8, u8, u8), String)>> {
    const NEU: (u8, u8, u8) = (0x9A, 0xA3, 0xA7);
    src.lines()
        .map(|line| vec![(NEU, line.to_string())])
        .collect()
}

/// Display width of `s` in terminal cells. `unicode-width` disagrees with most
/// terminal fonts on emoji — especially the colored shapes (🔴🟡🟢) and any glyph
/// forced to emoji presentation with VS16 (⚠️) — counting them as 1 while the
/// terminal draws 2. That single-cell drift accumulates and misaligns every
/// column after an emoji. Treat any emoji-presentation grapheme as 2 cells so
/// what the layout reserves matches what the terminal paints.
pub(crate) fn disp_width(s: &str) -> usize {
    s.graphemes(true).map(grapheme_width).sum()
}

pub(crate) fn grapheme_width(g: &str) -> usize {
    if g.chars().any(is_emoji_presentation) {
        return 2;
    }
    g.width()
}

/// Whether a scalar renders with emoji (double-width) presentation in terminals.
/// Covers the common pictographic blocks plus VS16, which forces emoji style on
/// an otherwise text-default symbol.
fn is_emoji_presentation(c: char) -> bool {
    c == '\u{FE0F}'
        || matches!(c as u32,
            0x1F300..=0x1FAFF   // symbols & pictographs (incl. 🔴), extended-A, emoji
            | 0x2600..=0x27BF   // misc symbols + dingbats (⚠ ✅ ❗ …)
            | 0x2B00..=0x2BFF   // misc symbols & arrows (⭐ …)
            | 0x1F000..=0x1F0FF // mahjong / dominoes / playing cards (wide)
        )
}

/// A legible minimum for the single flexible (widest) column.
const MIN_FLEX_COL: usize = 16;

/// Lay out a GFM table. Columns are sized to their widest cell (emoji-aware). If
/// they overflow, every descriptive column shares the available width instead
/// of sacrificing all but the single longest one. If even that can't fit a
/// legible grid, the table degrades to stacked "label: value" records.
/// Table grid rows plus copy policy. The grid's own horizontal rules are
/// chrome; data rows copy as painted (the `│` separators are the table's
/// visible structure, not a block decoration).
fn table_lines_with_copy(
    header: &[Vec<MdSpan>],
    rows: &[Vec<Vec<MdSpan>>],
    align: &[ColAlign],
    width: usize,
    theme: &Theme,
) -> (Vec<Line<'static>>, Vec<crate::selection::PlainRow>) {
    let lines = table_lines(header, rows, align, width, theme);
    let copy = lines
        .iter()
        .map(|line| {
            let first = line
                .spans
                .first()
                .and_then(|span| span.content.chars().next());
            crate::selection::PlainRow {
                skip: matches!(first, Some('╭' | '├' | '╰')),
                ..Default::default()
            }
        })
        .collect();
    (lines, copy)
}

fn table_lines(
    header: &[Vec<MdSpan>],
    rows: &[Vec<Vec<MdSpan>>],
    align: &[ColAlign],
    width: usize,
    theme: &Theme,
) -> Vec<Line<'static>> {
    let n_cols = header
        .len()
        .max(rows.iter().map(|r| r.len()).max().unwrap_or(0));
    if n_cols == 0 {
        return vec![Line::from("")];
    }

    // Natural column widths: the widest cell in each column (terminal-truthful).
    let mut colw = vec![1usize; n_cols];
    let mut consider = |row: &[Vec<MdSpan>]| {
        for (c, cell) in row.iter().enumerate() {
            let w: usize = cell.iter().map(|s| disp_width(s.text.as_str())).sum();
            colw[c] = colw[c].max(w);
        }
    };
    consider(header);
    for r in rows {
        consider(r);
    }

    // Fit to the available width. A full-grid row is `│ c │ c │`: n+1 vertical
    // bars plus one padding space on each side of every cell = 3*n + 1 columns
    // of chrome, leaving the rest for cell content.
    let sep_total = 3 * n_cols + 1;
    let budget = width.saturating_sub(sep_total).max(n_cols);
    let natural: usize = colw.iter().sum();
    if natural > budget {
        const LABEL_CAP: usize = 12;
        let long_cols = colw.iter().filter(|&&w| w > LABEL_CAP).count();
        // Tables with multiple long columns become visually shattered well
        // before they technically overflow: one column flexes, and the others
        // wrap into skinny fragments. Stacked records are easier to scan there.
        if ((n_cols >= 4) || long_cols >= 2) && width < 100 {
            return table_lines_stacked(header, rows, width, theme);
        }

        // A grid is only useful if every column can keep a legible minimum.
        // Short label columns keep their natural width; descriptive columns
        // need enough room to avoid one-word-per-line fragments.
        let legible: usize = colw.iter().map(|&w| w.min(MIN_FLEX_COL)).sum();
        if legible > budget {
            return table_lines_stacked(header, rows, width, theme);
        }

        // Fair width allocation. Every column starts at a legible floor so no
        // descriptive column collapses into one-grapheme-per-line fragments.
        // Columns that fit within an equal share of the surplus are then
        // satisfied outright — this protects short label/path columns. Whatever
        // is left is split among the still-hungry prose columns in proportion to
        // their unmet demand, so the column that is long on *every* row gets the
        // most room, instead of an equal split that a single outlier cell (one
        // very long entry in an otherwise short column) would skew.
        let natural = colw.clone();
        for (c, w) in colw.iter_mut().enumerate() {
            *w = natural[c].min(MIN_FLEX_COL);
        }
        let mut remaining = budget - colw.iter().sum::<usize>();
        loop {
            let hungry: Vec<usize> = (0..n_cols).filter(|&c| colw[c] < natural[c]).collect();
            if hungry.is_empty() || remaining == 0 {
                break;
            }
            let share = remaining / hungry.len();
            let fits: Vec<usize> = hungry
                .iter()
                .copied()
                .filter(|&c| natural[c] - colw[c] <= share)
                .collect();
            if fits.is_empty() {
                // Only oversized prose columns remain: split the rest by demand.
                let want: usize = hungry.iter().map(|&c| natural[c] - colw[c]).sum();
                for &c in &hungry {
                    let give = remaining * (natural[c] - colw[c]) / want;
                    colw[c] += give;
                    remaining -= give;
                }
                // Hand the rounding remainder to the hungriest columns.
                let mut order = hungry.clone();
                order.sort_by_key(|&c| std::cmp::Reverse(natural[c] - colw[c]));
                for &c in order.iter().cycle() {
                    if remaining == 0 {
                        break;
                    }
                    if colw[c] < natural[c] {
                        colw[c] += 1;
                        remaining -= 1;
                    }
                }
                break;
            }
            for c in fits {
                remaining -= natural[c] - colw[c];
                colw[c] = natural[c];
            }
        }
    }

    let border = Style::default().fg(theme.border.normal);
    let head_style = Style::default()
        .fg(theme.text.primary)
        .add_modifier(Modifier::BOLD);

    // Full-grid layout: an outer box with a rule between every row.
    let mut out = vec![table_border_line(&colw, "╭", "┬", "╮", border)];
    out.extend(render_table_row(
        header, &colw, align, head_style, theme, border,
    ));
    out.push(table_border_line(&colw, "├", "┼", "┤", border));
    for (i, r) in rows.iter().enumerate() {
        out.extend(render_table_row(
            r,
            &colw,
            align,
            Style::default().fg(theme.text.primary),
            theme,
            border,
        ));
        if i + 1 < rows.len() {
            out.push(table_border_line(&colw, "├", "┼", "┤", border));
        }
    }
    out.push(table_border_line(&colw, "╰", "┴", "╯", border));
    out
}

/// A horizontal grid rule spanning every column: `<left>──┬──<right>` with the
/// junction char between columns. Each column's dashes cover its content width
/// plus the one-space padding on each side (`w + 2`).
fn table_border_line(
    colw: &[usize],
    left: &str,
    mid: &str,
    right: &str,
    border: Style,
) -> Line<'static> {
    let mut s = String::from(left);
    for (c, &w) in colw.iter().enumerate() {
        if c > 0 {
            s.push_str(mid);
        }
        s.push_str(&"─".repeat(w + 2));
    }
    s.push_str(right);
    Line::from(Span::styled(s, border))
}

/// Fallback layout for a table too wide for a legible grid in the current
/// terminal: render each row as compact "label: value" fields (no borders),
/// with wrapped values aligned under the first value character.
fn table_lines_stacked(
    header: &[Vec<MdSpan>],
    rows: &[Vec<Vec<MdSpan>>],
    width: usize,
    theme: &Theme,
) -> Vec<Line<'static>> {
    let width = width.max(1);
    let label_style = Style::default()
        .fg(theme.text.primary)
        .add_modifier(Modifier::BOLD);

    let mut out: Vec<Line<'static>> = Vec::new();
    for (ri, row) in rows.iter().enumerate() {
        if ri > 0 {
            out.push(Line::from("")); // blank line between records
        }
        for (c, label_cell) in header.iter().enumerate() {
            let label: String = label_cell.iter().map(|s| s.text.as_str()).collect();
            let empty: Vec<MdSpan> = Vec::new();
            let value = row.get(c).unwrap_or(&empty);

            let prefix = format!("{label}: ");
            let prefix_width = disp_width(&prefix);
            if prefix_width >= width {
                out.push(Line::from(Span::styled(
                    prefix.trim_end().to_string(),
                    label_style,
                )));
                for mut vline in wrap_spans(
                    value,
                    width.saturating_sub(2).max(1),
                    theme,
                    Style::default().fg(theme.text.primary),
                    Some(theme.text.strong),
                ) {
                    let mut spans = vec![Span::raw("  ")];
                    spans.append(&mut vline.spans);
                    out.push(Line::from(spans));
                }
                continue;
            }

            let wrapped = wrap_spans(
                value,
                width - prefix_width,
                theme,
                Style::default().fg(theme.text.primary),
                Some(theme.text.strong),
            );
            for (line_index, mut vline) in wrapped.into_iter().enumerate() {
                let mut spans = if line_index == 0 {
                    vec![Span::styled(prefix.clone(), label_style)]
                } else {
                    vec![Span::raw(" ".repeat(prefix_width))]
                };
                spans.append(&mut vline.spans);
                out.push(Line::from(spans));
            }
        }
    }
    out
}

/// Render one table row: wrap each cell to its column width, then stack the
/// wrapped cell lines side by side, padding each to the column width with
/// GFM alignment (left / center / right).
fn render_table_row(
    cells: &[Vec<MdSpan>],
    colw: &[usize],
    align: &[ColAlign],
    base: Style,
    theme: &Theme,
    border: Style,
) -> Vec<Line<'static>> {
    let empty: Vec<MdSpan> = Vec::new();
    let wrapped: Vec<Vec<Line<'static>>> = (0..colw.len())
        .map(|c| {
            wrap_spans(
                cells.get(c).unwrap_or(&empty),
                colw[c].max(1),
                theme,
                base,
                Some(theme.text.strong),
            )
        })
        .collect();
    let height = wrapped.iter().map(|w| w.len()).max().unwrap_or(1).max(1);

    let mut lines: Vec<Line<'static>> = Vec::new();
    for li in 0..height {
        // Full-grid row: `│ cell │ cell │`, one padding space inside each border.
        let mut spans: Vec<Span<'static>> = vec![Span::styled("│ ", border)];
        for (c, &w) in colw.iter().enumerate() {
            if c > 0 {
                spans.push(Span::styled(" │ ", border));
            }
            let used = if let Some(line) = wrapped[c].get(li) {
                let u: usize = line
                    .spans
                    .iter()
                    .map(|s| disp_width(s.content.as_ref()))
                    .sum();
                let pad = w.saturating_sub(u);
                let col_align = align.get(c).copied().unwrap_or(ColAlign::None);
                let (left, right) = match col_align {
                    ColAlign::Right => (pad, 0),
                    ColAlign::Center => (pad / 2, pad - pad / 2),
                    ColAlign::Left | ColAlign::None => (0, pad),
                };
                if left > 0 {
                    spans.push(Span::raw(" ".repeat(left)));
                }
                spans.extend(line.spans.iter().cloned());
                if right > 0 {
                    spans.push(Span::raw(" ".repeat(right)));
                }
                u
            } else {
                spans.push(Span::raw(" ".repeat(w)));
                w
            };
            let _ = used;
        }
        spans.push(Span::styled(" │", border));
        lines.push(Line::from(spans));
    }
    lines
}

/// Word-wrap styled spans to `width` columns, preserving each span's style and
/// breaking overlong tokens (e.g. CJK runs) by grapheme.
fn wrap_spans(
    spans: &[MdSpan],
    width: usize,
    theme: &Theme,
    base: Style,
    strong: Option<Color>,
) -> Vec<Line<'static>> {
    wrap_spans_with_joiners(spans, width, theme, base, strong).0
}

/// [`wrap_spans`] plus, per row, how it joins the previous row: `None` starts
/// a new logical line, `Some(joiner)` is a soft wrap that dropped `joiner`
/// (often empty for CJK or an overlong token).
fn wrap_spans_with_joiners(
    spans: &[MdSpan],
    width: usize,
    theme: &Theme,
    base: Style,
    // Ink for `**strong**` spans, or `None` where bold is structural rather
    // than emphasis (headings). Code and links still override it.
    strong: Option<Color>,
) -> (Vec<Line<'static>>, Vec<Option<String>>) {
    let style_of = |s: &MdSpan| {
        let mut style = base;
        if s.bold {
            style = style.add_modifier(Modifier::BOLD);
            if let Some(fg) = strong {
                style = style.fg(fg);
            }
        }
        if s.italic {
            style = style.add_modifier(Modifier::ITALIC);
        }
        if s.code {
            style = Style::default().fg(theme.text.code);
        }
        if s.link.is_some() {
            // Match bare-URL treatment so markdown links and bare URLs look
            // the same (accent + bold + underline).
            style = crate::url_link::link_style(theme.accent.primary);
            if s.bold {
                style = style.add_modifier(Modifier::BOLD);
            }
            if s.italic {
                style = style.add_modifier(Modifier::ITALIC);
            }
        }
        style
    };

    let mut lines: Vec<Line<'static>> = Vec::new();
    let mut joiners: Vec<Option<String>> = Vec::new();
    let mut cur: Vec<Span<'static>> = Vec::new();
    let mut col = 0usize;
    // How the line being built joins the previous line. Set when a wrap
    // dropped whitespace; `None` means a logical line start.
    let mut pending: Option<String> = None;

    let flush = |cur: &mut Vec<Span<'static>>,
                 col: &mut usize,
                 lines: &mut Vec<Line<'static>>,
                 joiners: &mut Vec<Option<String>>,
                 pending: &mut Option<String>,
                 next: Option<String>| {
        lines.push(Line::from(std::mem::take(cur)));
        joiners.push(pending.take());
        *pending = next;
        *col = 0;
    };

    for span in spans {
        let style = style_of(span);
        // http(s) links keep accent+underline styling only. Embedding OSC 8 in
        // Span content is unsafe for the inline paint path (`truncate_to`
        // turns ESC into spaces and counts the URL as display width). Real
        // hyperlinks need a write_line-level zero-width channel — until then,
        // underline is the supported fallback.
        // Split into word / whitespace tokens.
        for token in split_tokens(&span.text) {
            if token == "\n" {
                flush(
                    &mut cur,
                    &mut col,
                    &mut lines,
                    &mut joiners,
                    &mut pending,
                    None,
                );
                continue;
            }
            let is_space = token.chars().all(|c| c == ' ');
            let tw = disp_width(&token);
            if is_space {
                if col == 0 {
                    continue; // drop leading spaces on a fresh line
                }
                if col + tw > width {
                    // This space is the joiner between the two visual rows.
                    flush(
                        &mut cur,
                        &mut col,
                        &mut lines,
                        &mut joiners,
                        &mut pending,
                        Some(token.clone()),
                    );
                } else {
                    cur.push(Span::styled(token.clone(), style));
                    col += tw;
                }
                continue;
            }
            // Bare http(s) inside a non-code token (including CJK-glued runs
            // like "地址：http://localhost:8081") get accent+underline. Whole-
            // token starts_with("http") misses those; split with the shared
            // detector used by click hit-testing.
            let pieces: Vec<(String, Style)> = if span.link.is_none() && !span.code {
                let link = crate::url_link::link_style(theme.accent.primary);
                crate::url_link::spans_with_bare_urls(&token, style, link)
                    .into_iter()
                    .map(|s| (s.content.to_string(), s.style))
                    .collect()
            } else {
                vec![(token.clone(), style)]
            };
            for (piece, piece_style) in pieces {
                let pw = disp_width(&piece);
                if pw > width {
                    // Break the overlong piece by grapheme.
                    for g in piece.graphemes(true) {
                        let gw = grapheme_width(g).max(1);
                        if col + gw > width && col > 0 {
                            // The break dropped no source character.
                            flush(
                                &mut cur,
                                &mut col,
                                &mut lines,
                                &mut joiners,
                                &mut pending,
                                Some(String::new()),
                            );
                        }
                        cur.push(Span::styled(g.to_string(), piece_style));
                        col += gw;
                    }
                } else {
                    if col + pw > width && col > 0 {
                        flush(
                            &mut cur,
                            &mut col,
                            &mut lines,
                            &mut joiners,
                            &mut pending,
                            Some(String::new()),
                        );
                    }
                    cur.push(Span::styled(piece, piece_style));
                    col += pw;
                }
            }
        }
    }
    if !cur.is_empty() || lines.is_empty() {
        lines.push(Line::from(cur));
        joiners.push(pending.take());
    }
    (lines, joiners)
}

/// Split text into maximal word and whitespace runs.
fn split_tokens(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut cur_space = false;
    for ch in text.chars() {
        if ch == '\n' {
            if !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
            }
            out.push("\n".to_string());
            cur_space = false;
            continue;
        }
        let is_space = ch == ' ';
        if cur.is_empty() {
            cur.push(ch);
            cur_space = is_space;
        } else if is_space == cur_space {
            cur.push(ch);
        } else {
            out.push(std::mem::take(&mut cur));
            cur.push(ch);
            cur_space = is_space;
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn syntax_set() -> &'static SyntaxSet {
    static SS: OnceLock<SyntaxSet> = OnceLock::new();
    // bat's bundled superset: syntect defaults plus TypeScript/TSX, TOML,
    // Dockerfile and the rest. Compiled in — no runtime download.
    SS.get_or_init(two_face::syntax::extra_newlines)
}

fn theme_set() -> &'static ThemeSet {
    static TS: OnceLock<ThemeSet> = OnceLock::new();
    TS.get_or_init(|| {
        let mut set = ThemeSet::load_defaults();
        if let Some(theme) = set.themes.get_mut("base16-ocean.dark") {
            extend_base16_type_scopes(theme);
        }
        set
    })
}

/// Teach base16-ocean.dark the type scopes modern grammars actually emit.
///
/// The bundled theme styles `entity.name.class`, but TypeScript aliases and
/// interfaces, Go type names and Rust structs use `entity.name.type.*`,
/// `entity.name.struct` and friends, and builtin types use `support.type.*`.
/// Without these rules those tokens fall through to plain text, so the
/// renderer has no colour to classify and the type role disappears. The ink is
/// the theme's own class colour; the UI's semantic palette resolves it later.
fn extend_base16_type_scopes(theme: &mut syntect::highlighting::Theme) {
    use syntect::highlighting::{Color, StyleModifier, ThemeItem};
    let class_ink = Color {
        r: 235,
        g: 203,
        b: 139,
        a: 255,
    };
    for selector in [
        "entity.name.type",
        "entity.name.struct",
        "entity.name.enum",
        "entity.name.trait",
        "support.type",
        "storage.type.go",
    ] {
        let Ok(scope) = selector.parse() else {
            continue;
        };
        theme.scopes.push(ThemeItem {
            scope,
            style: StyleModifier {
                foreground: Some(class_ink),
                background: None,
                font_style: None,
            },
        });
    }
}

/// Per-line syntax-highlighted runs: `(rgb, text)` per segment.
pub(crate) type HighlightedLine = Arc<Vec<((u8, u8, u8), String)>>;
pub(crate) type HighlightedLines = Vec<HighlightedLine>;

/// Upper bounds for the memoized highlight cache. The cache is derived data:
/// the same `(lang, code)` always maps to the same highlighted runs, and the
/// final color mapping happens later at render time, so entries never go stale
/// with a theme change. Bounds are on both entry count and retained source
/// bytes, so a session that pastes many large blocks cannot grow without limit.
const HIGHLIGHT_CACHE_MAX_ENTRIES: usize = 640;
const HIGHLIGHT_CACHE_MAX_BYTES: usize = 4 * 1024 * 1024;

struct HighlightEntry {
    lang: Option<String>,
    code: Arc<str>,
    lines: Arc<HighlightedLines>,
    /// Monotonic use counter; the smallest value is the eviction victim.
    last_used: u64,
}

/// Bounded LRU over highlighted code blocks. Entries are stored under the hash
/// of `(lang, code)` and compared by value on lookup, so a hash collision can
/// only produce an extra miss, never a wrong highlight.
#[derive(Default)]
struct HighlightCache {
    entries: HashMap<u64, HighlightEntry>,
    tick: u64,
    total_bytes: usize,
    hits: u64,
    misses: u64,
    /// Only the latest computed block can continue. Its source and rows share
    /// payload with the exact memo; old streaming prefixes retain no states.
    active: Option<HighlightContinuation>,
}

struct HighlightContinuation {
    lang: Option<String>,
    /// The grammar actually selected for this prefix. An untagged block can
    /// gain a shebang while it streams, so the same `lang` can resolve to a
    /// different grammar; reusing the old parse state would be wrong.
    syntax: String,
    code: Arc<str>,
    committed_bytes: usize,
    complete_lines: usize,
    state: (HighlightState, ParseState),
    /// Keep complete empty rows even when the display drops the final one.
    raw_lines: HighlightedLines,
}

impl HighlightCache {
    #[cfg(test)]
    fn clear(&mut self) {
        self.entries.clear();
        self.total_bytes = 0;
        self.active = None;
    }
    /// Bump and return the next use stamp.
    fn next_tick(&mut self) -> u64 {
        self.tick = self.tick.wrapping_add(1);
        self.tick
    }

    /// Return the memoized highlight for `(lang, code)`, or `None` on miss.
    fn get(&mut self, key: u64, lang: Option<&str>, code: &str) -> Option<Arc<HighlightedLines>> {
        let tick = self.next_tick();
        let entry = self.entries.get_mut(&key)?;
        if entry.lang.as_deref() != lang || entry.code.as_ref() != code {
            return None;
        }
        entry.last_used = tick;
        self.hits = self.hits.wrapping_add(1);
        Some(entry.lines.clone())
    }

    fn put(
        &mut self,
        key: u64,
        lang: Option<String>,
        code: Arc<str>,
        lines: Arc<HighlightedLines>,
    ) {
        let tick = self.next_tick();
        self.misses = self.misses.wrapping_add(1);
        let bytes = code.len();
        self.total_bytes += bytes;
        let replaced = self.entries.insert(
            key,
            HighlightEntry {
                lang,
                code,
                lines,
                last_used: tick,
            },
        );
        if let Some(old) = replaced {
            self.total_bytes = self.total_bytes.saturating_sub(old.code.len());
        }
        // Evict least-recently-used entries. The just-inserted entry is always
        // kept, even if a single block alone exceeds the byte bound, because a
        // single oversized block is still the most valuable cache entry.
        while self.entries.len() > HIGHLIGHT_CACHE_MAX_ENTRIES
            || (self.total_bytes > HIGHLIGHT_CACHE_MAX_BYTES && self.entries.len() > 1)
        {
            let victim = self
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.last_used)
                .map(|(key, _)| *key)
                .expect("cache is non-empty");
            if let Some(evicted) = self.entries.remove(&victim) {
                self.total_bytes = self.total_bytes.saturating_sub(evicted.code.len());
            } else {
                break;
            }
        }
    }
}

fn highlight_key(code: &str, lang: Option<&str>) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    lang.hash(&mut hasher);
    code.hash(&mut hasher);
    hasher.finish()
}

fn highlight_cache() -> &'static Mutex<HighlightCache> {
    static CACHE: OnceLock<Mutex<HighlightCache>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HighlightCache::default()))
}

fn lock_cache() -> std::sync::MutexGuard<'static, HighlightCache> {
    match highlight_cache().lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

/// Cumulative `(hits, misses)` of the syntax-highlight memo. Observability only:
/// used by the markdown benchmark to report the warm/cold split.
pub fn highlight_cache_stats() -> (u64, u64) {
    let cache = lock_cache();
    (cache.hits, cache.misses)
}

/// Drop every memoized highlight. Test-only: benchmarks need a true cold frame.
#[cfg(test)]
pub fn highlight_cache_clear() {
    let mut cache = lock_cache();
    cache.clear();
}

/// Test-only capacity observation. This measures reachable payload capacities,
/// not allocator RSS or syntect's private checkpoint heap. Held documents can
/// retain highlighted rows after memo eviction, so their union is separate.
#[cfg(test)]
pub(crate) fn highlight_cache_owned_snapshot(held_docs: &[&MdDoc]) -> serde_json::Value {
    highlight_cache_snapshot_inner(&lock_cache(), held_docs)
}

#[cfg(test)]
fn highlight_cache_snapshot_inner(
    cache: &HighlightCache,
    held_docs: &[&MdDoc],
) -> serde_json::Value {
    use std::collections::HashSet;
    use std::mem::size_of;

    #[derive(Default)]
    struct Payload {
        sources: HashSet<usize>,
        rows: HashSet<usize>,
        outputs: HashSet<usize>,
        source_bytes: usize,
        language_bytes: usize,
        row_vectors: usize,
        row_strings: usize,
        output_vectors: usize,
        active_vector: usize,
    }
    impl Payload {
        fn source(&mut self, source: &Arc<str>) {
            if self
                .sources
                .insert(Arc::as_ptr(source) as *const () as usize)
            {
                // Arc<str> has an exact-sized UTF-8 payload, not String spare capacity.
                self.source_bytes += source.len();
            }
        }
        fn row(&mut self, row: &HighlightedLine) {
            if self.rows.insert(Arc::as_ptr(row) as usize) {
                self.row_vectors += row.capacity() * size_of::<((u8, u8, u8), String)>();
                self.row_strings += row.iter().map(|(_, text)| text.capacity()).sum::<usize>();
            }
        }
        fn output(&mut self, output: &Arc<HighlightedLines>) {
            if self.outputs.insert(Arc::as_ptr(output) as usize) {
                self.output_vectors += output.capacity() * size_of::<HighlightedLine>();
                for row in output.iter() {
                    self.row(row);
                }
            }
        }
        fn value(&self) -> serde_json::Value {
            // Vec descriptors are themselves inline payload inside each Arc.
            // Arc headers/allocator rounding are deliberately not inferred.
            let vector_inline = (self.rows.len() + self.outputs.len()) * size_of::<Vec<usize>>();
            serde_json::json!({
                "unique_source_allocations": self.sources.len(),
                "source_utf8_bytes": self.source_bytes,
                "language_string_capacity_bytes": self.language_bytes,
                "unique_row_allocations": self.rows.len(),
                "row_vec_capacity_bytes": self.row_vectors,
                "row_string_capacity_bytes": self.row_strings,
                "unique_output_vec_allocations": self.outputs.len(),
                "output_vec_capacity_bytes": self.output_vectors,
                "active_raw_vec_capacity_bytes": self.active_vector,
                "arc_vector_inline_payload_bytes": vector_inline,
                "measured_payload_capacity_bytes": self.source_bytes + self.language_bytes
                    + self.row_vectors + self.row_strings + self.output_vectors + self.active_vector + vector_inline,
            })
        }
    }
    let mut payload = Payload::default();
    for entry in cache.entries.values() {
        payload.source(&entry.code);
        payload.language_bytes += entry.lang.as_ref().map_or(0, String::capacity);
        payload.output(&entry.lines);
    }
    if let Some(active) = &cache.active {
        payload.source(&active.code);
        payload.language_bytes +=
            active.lang.as_ref().map_or(0, String::capacity) + active.syntax.capacity();
        payload.active_vector = active.raw_lines.capacity() * size_of::<HighlightedLine>();
        for row in &active.raw_lines {
            payload.row(row);
        }
    }
    let cache_value = payload.value();
    for doc in held_docs {
        for block in &doc.blocks {
            if let MdBlock::Code { lines, .. } = block {
                payload.output(lines);
            }
        }
    }
    serde_json::json!({
        "schema": "highlight-cache-capacity/v1",
        "entries": cache.entries.len(), "map_capacity": cache.entries.capacity(),
        "accounted_source_budget_bytes": cache.total_bytes,
        "source_budget_limit_bytes": HIGHLIGHT_CACHE_MAX_BYTES,
        "entry_limit": HIGHLIGHT_CACHE_MAX_ENTRIES,
        "active_checkpoint_count": usize::from(cache.active.is_some()),
        "exact_hits": cache.hits, "memo_misses": cache.misses,
        "cache_and_active": cache_value,
        "held_document_count": held_docs.len(),
        "union_with_held_documents": payload.value(),
        "inline_cache_storage_bytes": size_of::<HighlightCache>(),
        "initialized_entry_inline_bytes": cache.entries.len() * size_of::<(u64, HighlightEntry)>(),
        "map_bucket_payload_capacity_estimate_bytes": cache.entries.capacity() * size_of::<(u64, HighlightEntry)>(),
        "unknown": ["Arc allocation headers/padding", "HashMap control bytes/physical bucket count",
                    "allocator metadata/rounding", "Syntect private state heap", "whole MdDoc prose/metadata and assistant source/layout"],
        "scope": "unique cache+active reachable code payload capacities; union adds held Code.lines only, not full document heap or exclusive ownership",
    })
}

/// The syntect language name to highlight `path` as, when the bundled syntax
/// set knows the file.
///
/// Matching is by whole file name first (so `Makefile`, `Dockerfile` and
/// `CMakeLists.txt` resolve), then by extension. A diff viewer asks this once
/// per file section; `None` means no grammar claims the path — the caller
/// decides whether that is still code (diff/fence context) and falls back to
/// Bash, or plain text.
pub(crate) fn syntax_name_for_path(path: &str) -> Option<String> {
    // Paths reach us both bare (`webhook.go`) and located (`webhook.go:792`,
    // from diff headers and fence titles). `Path::extension` treats the line
    // suffix as part of the extension, so strip it first.
    let path = path.trim().trim_matches('`');
    let file = match path.rsplit_once(':') {
        Some((file, line)) if !line.is_empty() && line.chars().all(|c| c.is_ascii_digit()) => file,
        _ => path,
    };
    let ss = syntax_set();
    let name = std::path::Path::new(file).file_name()?.to_str()?;
    // Sublime grammars list whole names such as `Makefile` in their
    // `file_extensions`, so the file name itself is the first token to try.
    if let Some(syntax) = ss.find_syntax_by_extension(name) {
        return Some(syntax.name.clone());
    }
    let extension = std::path::Path::new(file).extension()?.to_str()?;
    ss.find_syntax_by_extension(extension)
        .or_else(|| syntax_alias(extension).and_then(|alias| ss.find_syntax_by_token(alias)))
        .map(|syntax| syntax.name.clone())
}

/// Language tags that explicitly ask for plain text rather than code.
///
/// Tool output and logs reach fences tagged `text`/`log`/`output`; those must
/// never be guessed into Bash keywords.
const PLAIN_LANGUAGE_TAGS: &[&str] = &[
    "text",
    "plain",
    "plaintext",
    "txt",
    "log",
    "logs",
    "output",
    "console",
];

/// Language aliases the bundled set does not ship as its own grammar.
///
/// `two-face`'s fancy-regex build excludes JavaScript (Babel), the bat grammar
/// that carries JSX. The bundled JavaScript grammar still reads JSX code
/// (keywords, strings, comments, numbers, calls); JSX tags and attributes are
/// tokenized as identifiers/operators rather than dedicated JSX scopes.
const SYNTAX_ALIASES: &[(&str, &str)] =
    &[("jsx", "js"), ("javascriptreact", "js"), ("react", "js")];

fn syntax_alias(name: &str) -> Option<&'static str> {
    SYNTAX_ALIASES
        .iter()
        .find(|(alias, _)| alias.eq_ignore_ascii_case(name))
        .map(|(_, syntax)| *syntax)
}

/// Resolve the grammar for one code block.
///
/// - `Some(tag)` is explicit evidence that the caller is showing code: a fence
///   language or a resolved file path. A tag the bundled set does not know
///   falls back to Bash, so unsupported or mistyped languages still get a
///   generic code shape instead of flat text.
/// - `None` is no language evidence at all. Only a shebang/modeline in the
///   content proves it is code; ordinary tool logs stay Plain Text.
fn resolved_syntax<'a>(ss: &'a SyntaxSet, lang: Option<&str>, code: &str) -> &'a SyntaxReference {
    let Some(lang) = lang.map(str::trim).filter(|lang| !lang.is_empty()) else {
        return ss
            .find_syntax_by_first_line(code.lines().next().unwrap_or(""))
            .unwrap_or_else(|| ss.find_syntax_plain_text());
    };
    if PLAIN_LANGUAGE_TAGS
        .iter()
        .any(|tag| tag.eq_ignore_ascii_case(lang))
    {
        return ss.find_syntax_plain_text();
    }
    ss.find_syntax_by_token(lang)
        .or_else(|| ss.find_syntax_by_extension(lang))
        .or_else(|| syntax_alias(lang).and_then(|alias| ss.find_syntax_by_token(alias)))
        .or_else(|| ss.find_syntax_by_token("bash"))
        .unwrap_or_else(|| ss.find_syntax_plain_text())
}

/// Memoized [`highlight_code`]. While a message streams, every painted frame
/// re-parses the whole message; completed fenced blocks inside it are byte-for-
/// byte identical between frames, so this turns their repeated syntect work into
/// a cache hit. Only the still-growing tail block can miss.
pub(crate) fn highlight_code_cached(code: &str, lang: Option<&str>) -> Arc<HighlightedLines> {
    #[cfg(test)]
    if HIGHLIGHT_TEST_COLD.with(|cold| cold.get()) {
        return Arc::new(highlight_code(code, lang));
    }
    highlight_code_with_cache(code, lang, highlight_cache())
}

fn highlight_code_with_cache(
    code: &str,
    lang: Option<&str>,
    memo: &Mutex<HighlightCache>,
) -> Arc<HighlightedLines> {
    if code.is_empty() {
        return Arc::new(Vec::new());
    }
    let key = highlight_key(code, lang);
    let (hit, previous) = {
        let mut cache = memo.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let hit = cache.get(key, lang, code);
        let previous = if hit.is_none() {
            cache.active.take()
        } else {
            None
        };
        (hit, previous)
    };
    if let Some(lines) = hit {
        crate::profile::add("tui.syntect_cache_hit_count", 1);
        return lines;
    }
    let started = crate::profile::start();
    let syntax_name = resolved_syntax(syntax_set(), lang, code).name.clone();
    let reuse = previous.as_ref().is_some_and(|p| {
        p.lang.as_deref() == lang && p.syntax == syntax_name && code.starts_with(p.code.as_ref())
    });
    let source: Arc<str> = Arc::from(code);
    let (lines, active) = highlight_continued(source.clone(), lang, previous.filter(|_| reuse));
    crate::profile::add(
        if reuse {
            "tui.syntect_continuation_count"
        } else {
            "tui.syntect_cold_count"
        },
        1,
    );
    crate::profile::stop(started, "tui.syntect_ms");
    crate::profile::add("tui.syntect_cache_miss_count", 1);
    {
        let mut cache = memo.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        cache.put(key, lang.map(str::to_string), source, lines.clone());
        cache.active = active;
    }
    lines
}

fn highlight_continued(
    code: Arc<str>,
    lang: Option<&str>,
    previous: Option<HighlightContinuation>,
) -> (Arc<HighlightedLines>, Option<HighlightContinuation>) {
    let ss = syntax_set();
    let theme = &theme_set().themes["base16-ocean.dark"];
    let syntax = resolved_syntax(ss, lang, &code);
    let (mut h, mut raw, start) = match previous {
        Some(mut p) => {
            p.raw_lines.truncate(p.complete_lines);
            crate::profile::add("tui.syntect_complete_lines_reused", p.complete_lines as u64);
            (
                HighlightLines::from_state(theme, p.state.0, p.state.1),
                p.raw_lines,
                p.committed_bytes,
            )
        }
        None => (HighlightLines::new(syntax, theme), Vec::new(), 0),
    };
    let committed = code.rfind('\n').map_or(0, |i| i + 1);
    let mut valid = true;
    for line in LinesWithEndings::from(&code[start..committed]) {
        let (row, ok) = highlight_one_line(&mut h, line, ss);
        valid &= ok;
        raw.push(row);
    }
    let complete_lines = raw.len();
    // One checkpoint per computed suffix, not per line. Partial lines are
    // replayed from this checkpoint and never advance its parse state.
    let state = h.state();
    if committed < code.len() {
        let mut tail = HighlightLines::from_state(theme, state.0.clone(), state.1.clone());
        let (row, ok) = highlight_one_line(&mut tail, &code[committed..], ss);
        valid &= ok;
        raw.push(row);
    }
    let mut display = raw.clone();
    if display.last().is_some_and(|line| line.is_empty()) {
        display.pop();
    }
    let active = valid.then(|| HighlightContinuation {
        lang: lang.map(str::to_string),
        syntax: syntax.name.clone(),
        code,
        committed_bytes: committed,
        complete_lines,
        state,
        raw_lines: raw,
    });
    (Arc::new(display), active)
}

fn highlight_one_line(
    h: &mut HighlightLines<'_>,
    line: &str,
    ss: &SyntaxSet,
) -> (HighlightedLine, bool) {
    record_highlight_work(line);
    let ranges = h.highlight_line(line, ss);
    let valid = ranges.is_ok();
    let row = ranges
        .unwrap_or_default()
        .into_iter()
        .map(|(style, text)| {
            let c = style.foreground;
            ((c.r, c.g, c.b), text.trim_end_matches('\n').to_string())
        })
        .filter(|(_, text)| !text.is_empty())
        .collect();
    (Arc::new(row), valid)
}

/// Syntax-highlight a code block into per-line colored runs.
#[cfg(test)]
fn highlight_code(code: &str, lang: Option<&str>) -> HighlightedLines {
    let ss = syntax_set();
    let syntax = resolved_syntax(ss, lang, code);
    let theme = &theme_set().themes["base16-ocean.dark"];
    let mut h = HighlightLines::new(syntax, theme);

    let mut out = Vec::new();
    for line in LinesWithEndings::from(code) {
        out.push(highlight_one_line(&mut h, line, ss).0);
    }
    // Drop a trailing empty line from the final newline.
    if out.last().map(|l| l.is_empty()).unwrap_or(false) {
        out.pop();
    }
    out
}

/// Count the work actually submitted to syntect, including reprocessed tails.
fn record_highlight_work(line: &str) {
    crate::profile::add("tui.syntect_lines_processed", 1);
    crate::profile::add("tui.syntect_bytes_processed", line.len() as u64);
    #[cfg(test)]
    HIGHLIGHT_TEST_WORK.with(|work| {
        let (lines, bytes) = work.get();
        work.set((lines + 1, bytes + line.len()));
    });
}

#[cfg(test)]
thread_local! {
    // Test-thread local: parallel markdown tests cannot perturb this observer.
    static HIGHLIGHT_TEST_WORK: std::cell::Cell<(usize, usize)> = const { std::cell::Cell::new((0, 0)) };
    static HIGHLIGHT_TEST_COLD: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::ThemeId;

    #[test]
    fn measured_hot_set_reentry_preserves_rows_without_syntect_work() {
        let memo = Mutex::new(HighlightCache::default());
        let mut sources: Vec<String> = (0..574)
            .map(|i| format!("small code block {i}\n"))
            .collect();
        sources.push("large history code line\n".repeat(40_000));
        assert!(sources.iter().map(String::len).sum::<usize>() < HIGHLIGHT_CACHE_MAX_BYTES);
        let original: Vec<_> = sources
            .iter()
            .map(|s| highlight_code_with_cache(s, None, &memo))
            .collect();
        let mut held = MdDoc::default();
        for lines in &original {
            held.blocks.push(MdBlock::Code {
                lang: None,
                title: None,
                lines: lines.clone(),
            });
        }
        let before = highlight_cache_snapshot_inner(&memo.lock().unwrap(), &[&held]);
        HIGHLIGHT_TEST_WORK.with(|work| work.set((0, 0)));
        let replay: Vec<_> = sources
            .iter()
            .map(|s| highlight_code_with_cache(s, None, &memo))
            .collect();
        let actual_work = HIGHLIGHT_TEST_WORK.with(|work| work.get());
        assert_eq!(
            actual_work,
            (0, 0),
            "the measured 575-block hot set fits the source budget and must replay without highlighting"
        );
        assert!(
            original
                .iter()
                .zip(&replay)
                .all(|(old, new)| Arc::ptr_eq(old, new))
        );
        let after = highlight_cache_snapshot_inner(&memo.lock().unwrap(), &[&held]);
        assert_eq!(before["cache_and_active"], after["cache_and_active"]);
        assert_eq!(
            after["cache_and_active"],
            after["union_with_held_documents"]
        );
    }

    #[test]
    fn highlight_cache_evicts_lru_beyond_capacity_and_preserves_values() {
        let mut cache = HighlightCache::default();
        let lines = Arc::new(Vec::new());
        for key in 0..HIGHLIGHT_CACHE_MAX_ENTRIES as u64 {
            cache.put(key, None, Arc::from(format!("block {key}")), lines.clone());
        }
        assert!(cache.get(0, None, "block 0").is_some());
        let key = HIGHLIGHT_CACHE_MAX_ENTRIES as u64;
        cache.put(key, None, Arc::from(format!("block {key}")), lines.clone());
        assert_eq!(cache.entries.len(), HIGHLIGHT_CACHE_MAX_ENTRIES);
        assert!(
            cache.get(1, None, "block 1").is_none(),
            "least recent entry is evicted"
        );
        assert!(Arc::ptr_eq(&cache.get(0, None, "block 0").unwrap(), &lines));
        assert!(cache.get(key, None, "incorrect source").is_none());
        assert!(
            cache
                .get(key, Some("rust"), &format!("block {key}"))
                .is_none()
        );
        assert_eq!(
            cache.total_bytes,
            cache.entries.values().map(|e| e.code.len()).sum::<usize>()
        );
    }

    #[test]
    fn highlight_cache_retains_source_budget_and_single_oversized_exception() {
        let mut cache = HighlightCache::default();
        let lines = Arc::new(Vec::new());
        let half = "x".repeat(HIGHLIGHT_CACHE_MAX_BYTES / 2 + 1);
        cache.put(1, None, Arc::from(half.as_str()), lines.clone());
        cache.put(2, None, Arc::from(half.as_str()), lines.clone());
        assert_eq!(cache.entries.len(), 1);
        assert!(cache.total_bytes <= HIGHLIGHT_CACHE_MAX_BYTES);
        assert!(cache.get(1, None, &half).is_none());
        let oversized = "y".repeat(HIGHLIGHT_CACHE_MAX_BYTES + 1);
        cache.put(3, None, Arc::from(oversized.as_str()), lines);
        assert_eq!(cache.entries.len(), 1);
        assert_eq!(cache.total_bytes, oversized.len());
        assert!(cache.get(3, None, &oversized).is_some());
        cache.clear();
        assert_eq!(cache.total_bytes, 0);
        assert!(cache.active.is_none());
    }

    #[test]
    fn owned_snapshot_deduplicates_shared_rows_and_observes_document_retention() {
        let memo = Mutex::new(HighlightCache::default());
        let first = highlight_code_with_cache("a\nb", None, &memo);
        let second = highlight_code_with_cache("a\nbc\n", None, &memo);
        let mut old = MdDoc::default();
        old.blocks.push(MdBlock::Code {
            lang: None,
            title: None,
            lines: first,
        });
        let mut new = MdDoc::default();
        new.blocks.push(MdBlock::Code {
            lang: None,
            title: None,
            lines: second,
        });
        let docs = [&old, &new];
        let mut cache = memo.lock().unwrap();
        let before = highlight_cache_snapshot_inner(&cache, &docs);
        assert_eq!(before["cache_and_active"]["unique_source_allocations"], 2);
        assert_eq!(before["cache_and_active"]["source_utf8_bytes"], 8);
        assert_eq!(before["cache_and_active"]["unique_row_allocations"], 3);
        assert_eq!(
            before["cache_and_active"],
            before["union_with_held_documents"]
        );
        assert_eq!(before["active_checkpoint_count"], 1);
        cache.clear();
        let after = highlight_cache_snapshot_inner(&cache, &docs);
        assert_eq!(
            after["cache_and_active"]["measured_payload_capacity_bytes"],
            0
        );
        assert_eq!(after["active_checkpoint_count"], 0);
        assert_eq!(after["union_with_held_documents"]["source_utf8_bytes"], 0);
        assert_eq!(
            after["union_with_held_documents"]["unique_row_allocations"],
            3
        );
        assert!(
            after["union_with_held_documents"]["measured_payload_capacity_bytes"]
                .as_u64()
                .unwrap()
                > 0,
            "clearing the memo cannot free payload retained by old MdDocs"
        );
    }

    #[test]
    fn growing_code_reuses_complete_lines_actual_syntect_work() {
        let memo = Mutex::new(HighlightCache::default());
        let mut source = String::from("// gate_b_actual_work_unique_prefix\n");
        for i in 0..20 {
            source.push_str(&format!("let gate_b_work_{i} = {i};\n"));
        }
        source.push_str("let gate_b_partial");
        let original = highlight_code_with_cache(&source, Some("rust"), &memo);
        let original_snapshot = (*original).clone();
        source.push_str(" = 42;\n");
        HIGHLIGHT_TEST_WORK.with(|work| work.set((0, 0)));
        let grown = highlight_code_with_cache(&source, Some("rust"), &memo);
        let observed = HIGHLIGHT_TEST_WORK.with(|work| work.get());
        assert_eq!(
            observed,
            (1, "let gate_b_partial = 42;\n".len()),
            "only the previously incomplete line may be submitted to syntect again"
        );
        assert_eq!(*grown, highlight_code(&source, Some("rust")));
        assert_eq!(
            *original, original_snapshot,
            "old highlighted snapshots stay immutable"
        );
        assert!(
            Arc::ptr_eq(&original[0], &grown[0]),
            "stable row payload is shared"
        );
    }

    fn assert_append_equivalence(code: &str, lang: Option<&str>) {
        let memo = Mutex::new(HighlightCache::default());
        for end in code
            .char_indices()
            .map(|(i, _)| i)
            .chain(std::iter::once(code.len()))
        {
            let prefix = &code[..end];
            let actual = highlight_code_with_cache(prefix, lang, &memo);
            assert_eq!(
                *actual,
                highlight_code(prefix, lang),
                "append boundary {end}, lang {lang:?}"
            );
        }
    }

    #[test]
    fn incremental_highlight_matches_cold_at_every_multiline_append() {
        for (lang, code) in [
            (
                "rust",
                "/* outer\n /* nested */\n end */\nlet s = r###\"multi\nline\"###;\n",
            ),
            ("python", "s = '''first\nsecond'''\nprint(s)\n"),
            (
                "javascript",
                "/* multi\nline */\nconst t = `你好\n${1 + 2} 👩‍💻é`;\n",
            ),
            ("no-such-language", "raw\r\n中文\n\n\nlast"),
            ("rust", "\n\n/* x\r\ny */\r\nlet v = 1;\r\n\n\n"),
        ] {
            assert_append_equivalence(code, Some(lang));
        }
        assert_append_equivalence("plain\n\n\ntail", None);
    }

    #[test]
    fn incremental_nonappend_language_and_interleaving_fall_back_correctly() {
        let memo = Mutex::new(HighlightCache::default());
        for (lang, code) in [
            ("rust", "/* first\nsecond"),
            ("rust", "/* changed\nsecond */\n"),
            ("python", "/* changed\nsecond */\n"),
            ("rust", "short"),
            ("rust", "shorter\n"),
            ("rust", "unrelated\n"),
            ("rust", "shorter\ntail"),
        ] {
            let actual = highlight_code_with_cache(code, Some(lang), &memo);
            assert_eq!(*actual, highlight_code(code, Some(lang)));
            let cache = memo.lock().unwrap();
            assert_eq!(
                cache.total_bytes,
                cache.entries.values().map(|e| e.code.len()).sum::<usize>()
            );
            if let Some(active) = &cache.active {
                let entry = &cache.entries[&highlight_key(&active.code, active.lang.as_deref())];
                assert!(
                    Arc::ptr_eq(&active.code, &entry.code),
                    "no duplicated active source allocation"
                );
            }
        }
    }

    #[test]
    fn incremental_clear_discards_checkpoint_and_exact_hit_does_no_work() {
        let memo = Mutex::new(HighlightCache::default());
        let code = "// cold_clear_unique\nlet x = 1;\n";
        let first = highlight_code_with_cache(code, Some("rust"), &memo);
        HIGHLIGHT_TEST_WORK.with(|work| work.set((0, 0)));
        let hit = highlight_code_with_cache(code, Some("rust"), &memo);
        assert!(Arc::ptr_eq(&first, &hit));
        assert_eq!(HIGHLIGHT_TEST_WORK.with(|work| work.get()), (0, 0));
        memo.lock().unwrap().clear();
        let again = highlight_code_with_cache(code, Some("rust"), &memo);
        assert_eq!(*first, *again);
        assert_eq!(HIGHLIGHT_TEST_WORK.with(|work| work.get()), (2, code.len()));
    }

    #[test]
    fn growing_code_preserves_bounded_exact_prefix_replay_without_syntect_work() {
        let memo = Mutex::new(HighlightCache::default());
        let prefix = "// gate_b_retained_prefix\nlet x = 1;\npartial";
        let old = highlight_code_with_cache(prefix, Some("rust"), &memo);
        highlight_code_with_cache(&format!("{prefix} suffix\n"), Some("rust"), &memo);
        HIGHLIGHT_TEST_WORK.with(|work| work.set((0, 0)));
        let replay = highlight_code_with_cache(prefix, Some("rust"), &memo);
        assert_eq!(
            HIGHLIGHT_TEST_WORK.with(|work| work.get()),
            (0, 0),
            "existing bounded exact memo must keep an old prefix available on replay"
        );
        assert!(Arc::ptr_eq(&old, &replay));
    }

    #[test]
    fn incremental_growth_retains_bounded_exact_memo_with_one_checkpoint() {
        let memo = Mutex::new(HighlightCache::default());
        let mut code = String::new();
        let mut retained_source_bytes = 0;
        for n in 1..=100 {
            code.push_str("x\n");
            retained_source_bytes += code.len();
            highlight_code_with_cache(&code, None, &memo);
            let cache = memo.lock().unwrap();
            assert_eq!(cache.entries.len(), n);
            assert!(cache.entries.len() <= HIGHLIGHT_CACHE_MAX_ENTRIES);
            assert_eq!(cache.total_bytes, retained_source_bytes);
            assert!(cache.total_bytes <= HIGHLIGHT_CACHE_MAX_BYTES);
            assert!(cache.active.is_some());
        }
    }

    #[test]
    fn highlight_cache_replacement_counts_retained_source_and_checks_collision() {
        let mut cache = HighlightCache::default();
        let key = 123;
        let first = Arc::new(Vec::new());
        let second = Arc::new(Vec::new());
        cache.put(key, None, Arc::from("old"), first);
        cache.put(key, None, Arc::from("new-longer"), second.clone());
        assert_eq!(cache.entries.len(), 1);
        assert_eq!(cache.total_bytes, "new-longer".len());
        assert!(
            cache.get(key, None, "old").is_none(),
            "collision cannot return wrong rows"
        );
        assert!(cache.get(key, Some("rust"), "new-longer").is_none());
        assert!(Arc::ptr_eq(
            &cache.get(key, None, "new-longer").unwrap(),
            &second
        ));
    }

    #[test]
    fn incremental_markdown_layout_matches_cold_during_fence_and_reference_growth() {
        let theme = Theme::dark();
        for markdown in [
            "intro **bold\n\n```rust\n/* start\r\n end */\r\nlet x = r#\"你好\nraw\"#;\n\n```\n\n[ref][id]\n\n[id]: https://example.com\n",
            "```diff\n--- a/file\n+++ b/file\n-old\n+new\n```\n\n| A | B |\n|---|---|\n| x | y |\n",
        ] {
            let mut previous: Option<(MdDoc, MdDoc)> = None;
            for end in markdown
                .char_indices()
                .map(|(i, _)| i)
                .chain(std::iter::once(markdown.len()))
            {
                let actual = MdDoc::parse(&markdown[..end]);
                HIGHLIGHT_TEST_COLD.with(|cold| cold.set(true));
                let reference = MdDoc::parse(&markdown[..end]);
                HIGHLIGHT_TEST_COLD.with(|cold| cold.set(false));
                assert_eq!(actual, reference, "full parse at byte {end}");
                for width in [48, 80, 120] {
                    assert_eq!(
                        actual.to_lines(width, &theme),
                        reference.to_lines(width, &theme),
                        "layout at byte {end}, width {width}"
                    );
                }
                if let Some((old, snapshot)) = previous.take() {
                    assert_eq!(
                        old, snapshot,
                        "rendering a later prefix cannot mutate prior MdDoc"
                    );
                }
                previous = Some((actual.clone(), actual));
            }
        }
    }

    #[test]
    fn parses_headings_bold_and_code() {
        let doc = MdDoc::parse("# Title\n\nsome **bold** and `code`.\n\n```rust\nfn a() {}\n```");
        // Heading + paragraph + code block.
        assert!(matches!(doc.blocks[0], MdBlock::Heading { level: 1, .. }));
        assert!(matches!(doc.blocks[1], MdBlock::Paragraph(_)));
        assert!(matches!(doc.blocks.last(), Some(MdBlock::Code { .. })));
    }

    #[test]
    fn split_marks_all_but_last_block_stable() {
        let theme = Theme::no_color();
        // Three blocks: heading, paragraph, paragraph.
        let doc = MdDoc::parse("# Title\n\nfirst para\n\nsecond para");
        let (lines, stable) = doc.to_lines_split(80, &theme);
        // Split points at the LAST block ("second para"), so its line is live.
        assert!(stable > 0 && stable < lines.len());
        assert_eq!(
            lines[stable]
                .spans
                .iter()
                .map(|s| s.content.as_ref())
                .collect::<String>(),
            "second para"
        );
        // Everything up to `stable` is the settled heading + first paragraph.
        assert_eq!(doc.to_lines(80, &theme), lines);
    }

    #[test]
    fn split_of_single_one_line_block_is_all_live() {
        let doc = MdDoc::parse("just one paragraph");
        let (_lines, stable) = doc.to_lines_split(80, &Theme::no_color());
        assert_eq!(stable, 0, "a lone one-line block is entirely live");
    }

    #[test]
    fn split_commits_all_but_last_line_of_a_streaming_paragraph() {
        // A single long paragraph that wraps to several lines: while it streams,
        // every line except the final (still-growing) one is stable and commits
        // to scrollback — so streamed text flows top-down instead of piling up in
        // the bottom-pinned live region and growing upward.
        let text = "一".repeat(120); // 240 cols → several lines at width 20
        let doc = MdDoc::parse(&text);
        let (lines, stable) = doc.to_lines_split(20, &Theme::no_color());
        assert!(lines.len() > 2, "should wrap to multiple lines");
        assert_eq!(
            stable,
            lines.len() - 1,
            "only the growing last line stays live"
        );
    }

    #[test]
    fn unclosed_streaming_strong_keeps_the_whole_block_live() {
        let text = format!("> **{}", "CodeLeveler 是一个跨平台编程 Agent。".repeat(8));
        let doc = MdDoc::parse(&text);
        let (lines, stable) = doc.to_lines_split(20, &Theme::no_color());

        assert!(lines.len() > 2, "fixture must wrap across several lines");
        assert_eq!(
            stable, 0,
            "an emphasis opener can be closed by a later delta, so no line in that block is stable"
        );
    }

    #[test]
    fn wraps_long_cjk_paragraph() {
        let text = "一".repeat(100);
        let doc = MdDoc::parse(&text);
        let lines = doc.to_lines(20, &Theme::no_color());
        // 100 full-width chars = 200 cols, must wrap into multiple lines <= 20.
        assert!(lines.len() > 1);
        for line in &lines {
            let w: usize = line.spans.iter().map(|s| s.content.width()).sum();
            assert!(w <= 20, "line exceeds width: {w}");
        }
    }

    #[test]
    fn preserves_manual_line_breaks_for_structured_output() {
        let doc = MdDoc::parse("文件 │ 变更 │ 说明\n────┼──────┼────\na.go │ +1 │ ok");
        let lines = doc.to_lines(80, &Theme::no_color());
        let rendered: Vec<String> = lines
            .iter()
            .map(|line| {
                line.spans
                    .iter()
                    .map(|span| span.content.as_ref())
                    .collect()
            })
            .collect();

        assert!(rendered.iter().any(|line| line.contains("文件 │ 变更")));
        assert!(rendered.iter().any(|line| line.contains("────┼──────")));
        assert!(rendered.iter().any(|line| line.contains("a.go │ +1")));
    }

    #[test]
    fn renders_bold_span_with_modifier() {
        let doc = MdDoc::parse("**hi**");
        let lines = doc.to_lines(40, &Theme::dark());
        let bold = lines[0]
            .spans
            .iter()
            .any(|s| s.style.add_modifier.contains(Modifier::BOLD));
        assert!(bold);
    }

    #[test]
    fn paragraph_uses_assistant_message_color() {
        let theme = Theme::light();
        let lines = MdDoc::parse("plain body").to_lines(40, &theme);
        assert!(
            lines[0]
                .spans
                .iter()
                .any(|s| s.style.fg == Some(theme.text.primary)),
            "assistant prose must use the reading-text role, not a muted/dim fg"
        );
    }

    /// The tone is the ONLY source of the progress/answer hierarchy: interim
    /// narration is one step down, an answer and unclassified reading prose
    /// keep the reading ink. Markdown elements below the base all still win.
    #[test]
    fn tone_selects_the_base_prose_ink_in_one_place() {
        let theme = Theme::dark();
        let body = |tone: AssistantTone| {
            MdDoc::parse("正文")
                .to_lines_split_with_tone(40, &theme, tone)
                .0[0]
                .spans
                .iter()
                .find(|s| s.content.contains("正文"))
                .and_then(|s| s.style.fg)
        };
        assert_eq!(body(AssistantTone::Progress), Some(theme.text.secondary));
        assert_eq!(body(AssistantTone::Plain), Some(theme.text.primary));
        // An answer's first paragraph is its lead, which is its own role.
        assert_eq!(body(AssistantTone::Final), Some(theme.text.final_lead));
    }

    #[test]
    fn primary_headings_use_the_theme_accent_while_body_stays_primary() {
        let theme = Theme::dark();
        let lines = MdDoc::parse("## 现在的实现对不对\n\n正文保持原色").to_lines(40, &theme);

        assert!(
            lines[0]
                .spans
                .iter()
                .all(|span| span.style.fg == Some(theme.accent.secondary)),
            "the complete H1/H2 heading should use the readable accent color"
        );
        assert!(
            lines[2]
                .spans
                .iter()
                .all(|span| span.style.fg == Some(theme.text.primary)),
            "heading emphasis must not recolor assistant prose"
        );
    }

    #[test]
    fn h3_uses_the_secondary_heading_accent_without_a_leading_bar() {
        let theme = Theme::dark();
        let lines = MdDoc::parse("### 细节").to_lines(40, &theme);

        assert!(
            lines[0]
                .spans
                .iter()
                .all(|span| span.style.fg == Some(theme.accent.primary)),
            "H3 should separate sections with the quieter heading accent"
        );
        assert!(!lines[0].to_string().starts_with('▎'));
        assert!(
            lines[0]
                .spans
                .iter()
                .all(|span| span.style.add_modifier.contains(Modifier::BOLD))
        );
    }

    #[test]
    fn h4_and_below_remain_bold_primary_text() {
        let theme = Theme::dark();
        let lines = MdDoc::parse("#### 细节").to_lines(40, &theme);

        assert!(
            lines[0]
                .spans
                .iter()
                .all(|span| span.style.fg == Some(theme.text.primary)),
            "H4-H6 should not make long answers overly colorful"
        );
        assert!(
            lines[0]
                .spans
                .iter()
                .all(|span| span.style.add_modifier.contains(Modifier::BOLD))
        );
    }

    #[test]
    fn inline_code_uses_a_distinct_noninteractive_color() {
        for id in ThemeId::FIXED {
            let theme = Theme::named(id);
            let lines =
                MdDoc::parse("open `backend/internal/modules/` then [docs](https://example.com)")
                    .to_lines(100, &theme);
            let code = lines
                .iter()
                .flat_map(|line| line.spans.iter())
                .find(|span| span.content.contains("backend/internal/modules/"))
                .expect("inline code span");

            assert_eq!(code.style.fg, Some(theme.text.code), "{id}");
            assert_ne!(code.style.fg, Some(theme.text.primary), "{id}");
            assert_ne!(code.style.fg, Some(theme.text.secondary), "{id}");
            assert_ne!(code.style.fg, Some(theme.accent.primary), "{id}");
            assert!(
                !code
                    .style
                    .add_modifier
                    .intersects(Modifier::BOLD | Modifier::UNDERLINED),
                "inline code must not look clickable: {id}"
            );
        }
    }

    #[test]
    fn parses_and_renders_gfm_table() {
        let doc =
            MdDoc::parse("| 目录 | 用途 |\n|------|------|\n| core | 核心库 |\n| cli | 命令行 |");
        // One table block with a 2-cell header and two body rows.
        match doc.blocks.first() {
            Some(MdBlock::Table { header, rows, .. }) => {
                assert_eq!(header.len(), 2);
                assert_eq!(rows.len(), 2);
            }
            other => panic!("expected a table block, got {other:?}"),
        }
        // Rendered output must not leak the raw pipe/dash syntax.
        let lines = doc.to_lines(60, &Theme::no_color());
        let text: String = lines
            .iter()
            .flat_map(|l| l.spans.iter().map(|s| s.content.to_string()))
            .collect();
        assert!(text.contains("目录") && text.contains("核心库"));
        assert!(
            !text.contains("|------|"),
            "raw table separator leaked: {text}"
        );
    }

    #[test]
    fn full_grid_table_has_outer_box_and_row_lines() {
        let md = "| 项目 | 结果 |\n|---|---|\n| 重建 | 装好 |\n| 表格 | 生效 |";
        let lines: Vec<String> = MdDoc::parse(md)
            .to_lines(40, &Theme::no_color())
            .iter()
            .map(|l| l.spans.iter().map(|s| s.content.to_string()).collect())
            .collect();
        let joined = lines.join("\n");
        assert!(
            joined.contains('╭') && joined.contains('┬') && joined.contains('╮'),
            "top box: {joined}"
        );
        assert!(
            joined.contains('├') && joined.contains('┼') && joined.contains('┤'),
            "row/header separators: {joined}"
        );
        assert!(
            joined.contains('╰') && joined.contains('┴') && joined.contains('╯'),
            "bottom box: {joined}"
        );
        assert!(joined.contains('│'), "vertical column borders: {joined}");
        // A full grid puts a ├─┼─┤ line between the two body rows: at least two
        // such separators (header rule + one inter-row).
        let seps = lines.iter().filter(|l| l.starts_with('├')).count();
        assert!(
            seps >= 2,
            "expected header + inter-row separators, got {seps}: {joined}"
        );
        // Still no line exceeds the pane width.
        for l in &lines {
            assert!(
                disp_width(l) <= 40,
                "grid line exceeds width: {} ({l})",
                disp_width(l)
            );
        }
    }

    #[test]
    fn wide_table_never_exceeds_pane_width() {
        // Reproduces the TUI overflow: a table whose "改动" column holds a long
        // code-ish line must wrap, never run off the right edge.
        let md = "| # | 文件 | 改动 |\n|---|------|------|\n| 1 | internal/worker/executor.go:135 | runIssuePreprocess 里先 e.gitManager.GetOrClone(ctx, task.Repository) 拿 repoPath, 再传给 issuepre.Run(ctx, task, repoPath, deps) |";
        let doc = MdDoc::parse(md);
        for w in [60usize, 80, 100, 120] {
            let lines = doc.to_lines(w, &Theme::no_color());
            for line in &lines {
                let width: usize = line.spans.iter().map(|s| disp_width(&s.content)).sum();
                assert!(width <= w, "table line exceeds pane width {w}: got {width}");
            }
        }
    }

    #[test]
    fn highlights_code_block() {
        let doc = MdDoc::parse("```rust\nlet x = 1;\n```");
        let lines = doc.to_lines(80, &Theme::dark());
        assert!(!lines.is_empty());
    }

    #[test]
    fn long_code_line_wraps_instead_of_truncating() {
        let long = "x".repeat(120);
        let doc = MdDoc::parse(&format!("```\n{long}\n```"));
        let lines = doc.to_lines(30, &Theme::no_color());
        // 120 cols at width 30 (28 avail after indent) must wrap to several rows,
        // none exceeding the pane width.
        assert!(lines.len() >= 4, "wide code must wrap: {}", lines.len());
        for line in &lines {
            let w: usize = line.spans.iter().map(|s| disp_width(&s.content)).sum();
            assert!(w <= 30, "wrapped code line exceeds width: {w}");
        }
    }

    // --- Table layout robustness (emoji width, flex column, narrow fallback) ---

    fn line_text(l: &Line) -> String {
        l.spans.iter().map(|s| s.content.as_ref()).collect()
    }

    /// Display widths of each column region in a rendered grid row, split on
    /// the vertical border. The full-grid layout has outer bars (`│ c │ c │`),
    /// so the empty regions outside them are dropped. Measured with the
    /// terminal-truthful [`disp_width`].
    fn col_region_widths(l: &Line) -> Vec<usize> {
        let text = line_text(l);
        let trimmed = text.trim().trim_start_matches('│').trim_end_matches('│');
        trimmed.split('│').map(disp_width).collect()
    }

    #[test]
    fn emoji_cell_keeps_columns_aligned() {
        // `unicode-width` counts an emoji-presentation glyph (⚠️ = base + VS16)
        // as 1 cell, but terminals draw 2. If the layout reserves by that count,
        // every column after the emoji drifts. Columns must stay aligned when a
        // cell holds an emoji.
        let doc = MdDoc::parse(
            "| 名称 | 级别 | 说明 |\n|---|---|---|\n\
             | 沙箱 | ⚠️ | 双层隔离 |\n\
             | 记忆 | ok | 跨会话 |",
        );
        let lines = doc.to_lines(60, &Theme::no_color());
        let rows: Vec<Vec<usize>> = lines
            .iter()
            .filter(|l| line_text(l).contains('│'))
            .map(col_region_widths)
            .collect();
        assert!(rows.len() >= 3, "header + two body rows");
        let first = &rows[0];
        for (i, r) in rows.iter().enumerate() {
            assert_eq!(
                r, first,
                "row {i} column widths drifted: {r:?} vs header {first:?}"
            );
        }
    }

    #[test]
    fn wide_text_column_flexes_instead_of_crushing_short_columns() {
        // A tiny label column beside a long prose column. When the natural table
        // overflows, the short column must keep (roughly) its natural width while
        // the prose column absorbs the slack — not shrink both proportionally.
        let long = "关于这条目的详细说明反复强调很多遍以便超过可用宽度触发压缩逻辑";
        let md = format!("| # | 说明 |\n|---|---|\n| 1 | {long} |\n| 2 | {long} |");
        let doc = MdDoc::parse(&md);
        let lines = doc.to_lines(40, &Theme::no_color());
        let header = lines
            .iter()
            .find(|l| line_text(l).contains('│'))
            .map(col_region_widths)
            .expect("a grid header row");
        // "#" column natural width is 1–2; proportional shrink would crush it to 1
        // while still overflowing the prose column. Flex keeps it at natural.
        assert!(
            header[0] >= 1 && header[0] <= 4,
            "short column should stay near natural, got {}",
            header[0]
        );
        // The prose column got the remaining budget (clearly wider than the label).
        assert!(
            header[1] > header[0] * 3,
            "prose column should flex to absorb the width: {header:?}"
        );
    }

    #[test]
    fn narrow_terminal_falls_back_to_stacked_records() {
        // Three columns cannot form a legible grid in a very narrow terminal;
        // the table degrades to stacked "label: value" records (no vertical
        // borders) so it stays readable.
        let doc = MdDoc::parse(
            "| 名称 | 级别 | 说明 |\n|---|---|---|\n| 沙箱隔离 | 严重 | 双层隔离机制 |",
        );
        let lines = doc.to_lines(18, &Theme::no_color());
        let text: String = lines.iter().map(|l| line_text(l) + "\n").collect();
        assert!(
            !text.contains('│'),
            "narrow render must not draw grid borders: {text}"
        );
        // Every header label is still present as a field key.
        for label in ["名称", "级别", "说明"] {
            assert!(text.contains(label), "missing field {label} in: {text}");
        }
        // The values survive too.
        assert!(text.contains("双层隔离机制"), "value missing: {text}");
    }

    #[test]
    fn stacked_records_keep_labels_inline_and_hang_wrapped_values() {
        let doc = MdDoc::parse("| 问题 | 风险 |\n|---|---|\n| 修复 | abcdefghijklmnop |");
        let lines = doc.to_lines(18, &Theme::no_color());
        let text: Vec<String> = lines.iter().map(line_text).collect();

        assert_eq!(text[0], "问题: 修复");
        assert_eq!(text[1], "风险: abcdefghijkl");
        assert_eq!(text[2], "      mnop");
    }

    #[test]
    fn multicolumn_table_stacks_before_columns_shatter() {
        // Four-column progress tables with Chinese headers and long prose are
        // common in model answers. At moderate TUI widths a grid fits on paper,
        // but each column becomes a stack of fragments; prefer records instead.
        let doc = MdDoc::parse(
            "| 诊断项 | 之前 | 之后 | 理由 |\n\
             |---|---|---|---|\n\
             | 默认 provider | 只看原始环境变量 | 合并 .env 后再判断 | 保证 doctor 和真实启动路径一致 |",
        );
        let lines = doc.to_lines(78, &Theme::no_color());
        let text: String = lines.iter().map(|l| line_text(l) + "\n").collect();
        assert!(
            !text.contains('│'),
            "moderately narrow multicolumn tables should not draw a shattered grid: {text}"
        );
        for label in ["诊断项", "之前", "之后", "理由"] {
            assert!(text.contains(label), "missing field {label} in: {text}");
        }
        assert!(text.contains("真实启动路径一致"), "value missing: {text}");
    }

    #[test]
    fn two_long_columns_stack_instead_of_crushing_the_non_flex_column() {
        // Final summaries often use two-column tables where both columns are
        // prose-like. Flexing only the widest column leaves the other column at
        // a tiny label cap, which renders as broken vertical fragments.
        let doc = MdDoc::parse(
            "| 测试 | 覆盖场景 |\n\
             |---|---|\n\
             | duplicate provider ids generate warning | 重复 id 产生 warning，只保留第一个 provider |\n\
             | JSON output includes generic diagnostics | JSON 格式包含 provider 信息和 masked key |",
        );
        let lines = doc.to_lines(78, &Theme::no_color());
        let text: String = lines.iter().map(|l| line_text(l) + "\n").collect();
        assert!(
            !text.contains('│'),
            "two long columns should fall back to stacked records: {text}"
        );
        for label in ["测试", "覆盖场景"] {
            assert!(text.contains(label), "missing field {label} in: {text}");
        }
        assert!(text.contains("只保留第一个"), "value missing: {text}");
    }

    #[test]
    fn wide_three_column_table_keeps_all_descriptive_columns_readable() {
        // Review tables often have three descriptive columns. Even on a wide
        // terminal, assigning all overflow to the longest column must not crush
        // the other two to label-sized vertical fragments.
        let doc = MdDoc::parse(
            "| 问题 | 位置 | 风险 |\n\
             |---|---|---|\n\
             | assignByRules 没有 milestone 适配器 | run.go:258 cleanIssueContent | 目前只做 TrimSpace 和空串兜底，模板占位符与日志冗余都没有去除，会导致模型收到大量噪音并影响分类准确率 |\n\
             | CreateRecord 的 IssueURL 未填写 | issuepre_adapter.go:122-126 | RecordsSeed 里有 IssueURL 字段，但执行任务和 webhook 入队都没有填充，审计日志会丢失关联信息 |",
        );
        let lines = doc.to_lines(160, &Theme::no_color());
        let header = lines
            .iter()
            .find(|l| line_text(l).contains('│'))
            .map(col_region_widths)
            .expect("a grid header row");

        assert_eq!(header.len(), 3);
        assert!(
            header[0] >= 20,
            "issue column was crushed into vertical fragments: {header:?}"
        );
        assert!(
            header[1] >= 24,
            "location column was crushed into vertical fragments: {header:?}"
        );
    }

    #[test]
    fn overflow_surplus_favors_the_widest_prose_column() {
        // When a table overflows, the leftover width is split by demand, not
        // equally: the column that is long on every row (风险) must end up wider
        // than an equal share — otherwise it wraps into many cramped lines while
        // a mostly-short column keeps a wasteful gutter (the old equal split).
        let doc = MdDoc::parse(
            "| 问题 | 位置 | 风险 |\n\
             |---|---|---|\n\
             | 清洗逻辑过于简陋 | run.go:258 cleanIssueContent | 目前只做了 TrimSpace 和空串兜底，模板占位符与日志冗余的去除逻辑尚未实现，会导致模型收到大量模板噪音并影响分类准确率 |\n\
             | IssueURL 未填写 | issuepre_adapter.go:122-126 | RecordSeed 里有 IssueURL 字段，但执行任务和 webhook 入队都没有填充，审计日志落库会是空串并丢失关联信息 |",
        );
        let width = 100;
        let header = doc
            .to_lines(width, &Theme::no_color())
            .iter()
            .find(|l| line_text(l).contains('│'))
            .map(col_region_widths)
            .expect("a grid header row");
        assert_eq!(header.len(), 3);
        // The prose column outscores an equal three-way split of the budget.
        assert!(
            header[2] > width / 3,
            "prose column did not win the surplus: {header:?}"
        );
        // …and beats the mostly-short problem column.
        assert!(
            header[2] > header[0],
            "prose column should be wider than the short label column: {header:?}"
        );
    }

    #[test]
    fn disp_width_counts_emoji_as_two() {
        assert_eq!(
            disp_width("⚠\u{FE0F}"),
            2,
            "emoji-presentation glyph is 2 cells"
        );
        assert_eq!(disp_width("🔴"), 2);
        assert_eq!(disp_width("🟡"), 2);
        assert_eq!(disp_width("ab"), 2, "ascii unchanged");
        assert_eq!(disp_width("中"), 2, "CJK unchanged");
    }

    #[test]
    fn short_code_is_inline_without_black_box() {
        let doc = MdDoc::parse("```rust\nlet x = 1;\n```");
        let lines = doc.to_lines(40, &Theme::no_color());
        let text: Vec<String> = lines
            .iter()
            .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
            .collect();
        assert!(
            !text
                .iter()
                .any(|l| l.contains('┌') || l.contains('┃') || l.starts_with('·')),
            "short code must not use container: {text:?}"
        );
    }

    #[test]
    fn file_code_uses_light_header() {
        let doc = MdDoc::parse(
            "```go webhook.go:792\nfn main() {}\nfn other() {}\nfn third() {}\nfn fourth() {}\nfn fifth() {}\n```",
        );
        let theme = Theme::dark();
        let lines = doc.to_lines(40, &theme);
        let text: Vec<String> = lines
            .iter()
            .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
            .collect();
        assert!(
            text.iter().any(|l| l.contains("webhook.go:792")),
            "path header missing: {text:?}"
        );
        assert!(
            !text
                .iter()
                .any(|l| l.starts_with('┃') || l.starts_with('┌')),
            "no heavy black box: {text:?}"
        );
    }

    #[test]
    fn full_code_visibility_contract_matrix() {
        let theme = Theme::no_color();
        for case in crate::code_block::visibility_fixtures::cases() {
            let doc = MdDoc::parse(&case.markdown);
            let blocks: Vec<_> = doc
                .blocks
                .iter()
                .filter(|b| matches!(b, MdBlock::Code { .. }))
                .collect();
            assert_eq!(blocks.len(), case.bodies.len(), "{} fence count", case.name);
            for width in [48, 80, 120, 48] {
                for (block, source) in blocks.iter().zip(&case.bodies) {
                    let mut projected = Vec::new();
                    render_block(
                        block,
                        width,
                        &theme,
                        AssistantTone::Plain,
                        false,
                        &mut projected,
                        &mut Vec::new(),
                    );
                    let header_rows = usize::from(
                        source.lines().count() > crate::code_block::SHORT_CODE_MAX_LINES,
                    );
                    let visible: String = projected
                        .iter()
                        .skip(header_rows)
                        .flat_map(|line| {
                            line.spans.iter().skip(1).map(|span| span.content.as_ref())
                        })
                        .collect();
                    assert_eq!(
                        visible,
                        source.replace('\n', ""),
                        "{} width {width}: exact text/order/count",
                        case.name
                    );
                }
            }
        }
    }

    #[test]
    fn code_fence_preserves_all_text_across_resize() {
        let theme = Theme::no_color();
        for source_lines in [6, 40] {
            let body: String = (0..source_lines)
                .map(|i| format!("row{i:02}-{}-END{i:02}\n", "x".repeat(180)))
                .collect();
            for info in ["text", "text snippet.rs:1"] {
                for closing in ["```", ""] {
                    let doc = MdDoc::parse(&format!("```{info}\n{body}{closing}"));
                    for width in [48, 120, 48] {
                        let lines = doc.to_lines(width, &theme);
                        let visible: String = lines
                            .iter()
                            .skip(1)
                            .flat_map(|l| l.spans.iter().skip(1).map(|s| s.content.as_ref()))
                            .collect();
                        assert_eq!(
                            visible,
                            body.replace('\n', ""),
                            "width {width}, source lines {source_lines}, info {info}, closing {closing}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn long_code_fence_preserves_middle_for_conversation_scrolling() {
        let body: String = (0..40).map(|i| format!("line {i}\n")).collect();
        let doc = MdDoc::parse(&format!("```rust\n{body}```"));
        let lines = doc.to_lines(60, &Theme::no_color());
        let text: Vec<String> = lines
            .iter()
            .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
            .collect();
        for i in 0..40 {
            assert!(
                text.iter().any(|l| l.trim() == format!("line {i}")),
                "source line {i} must remain readable"
            );
        }
        assert!(!text.iter().any(|l| l.contains("lines omitted")));
    }

    #[test]
    fn diff_fence_uses_diff_view_not_code_block() {
        let md = "```diff\n--- a/auth.go\n+++ b/auth.go\n@@ -120,2 +120,2 @@\n- old\n+ new\n```";
        let doc = MdDoc::parse(md);
        let lines = doc.to_lines(60, &Theme::no_color());
        let text: Vec<String> = lines
            .iter()
            .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
            .collect();
        assert!(
            text.iter()
                .any(|l| l.contains('▼') || l.contains("auth.go")),
            "diff header missing: {text:?}"
        );
        assert!(
            !text
                .iter()
                .any(|l| l.starts_with('┌') || l.starts_with('┃')),
            "diff must not use CodeBlock chrome: {text:?}"
        );
    }

    #[test]
    fn table_alignment_pads_right_column() {
        // Col0 left, col1 right-aligned numbers.
        let doc = MdDoc::parse("| name | n |\n|:-----|----:|\n| a | 1 |\n| bb | 22 |");
        match doc.blocks.first() {
            Some(MdBlock::Table { align, .. }) => {
                assert_eq!(align.len(), 2);
                assert_eq!(align[0], ColAlign::Left);
                assert_eq!(align[1], ColAlign::Right);
            }
            other => panic!("expected table: {other:?}"),
        }
        let lines = doc.to_lines(40, &Theme::no_color());
        let body: Vec<String> = lines
            .iter()
            .map(line_text)
            .filter(|t| t.contains('│') && (t.contains('a') || t.contains("bb")))
            .collect();
        assert!(
            !body.is_empty(),
            "expected body rows, got {:?}",
            lines.iter().map(line_text).collect::<Vec<_>>()
        );
        // Right-aligned "1" should not sit flush left of the second cell region.
        // With right align, the digit is closer to the right border than left.
        for row in &body {
            if row.contains('1') && !row.contains("22") {
                let after_last_bar = row.rsplit('│').nth(1).unwrap_or("");
                assert!(
                    after_last_bar.trim_start().starts_with('1') || after_last_bar.contains(" 1"),
                    "right-aligned cell should pad on the left: {row:?}"
                );
            }
        }
    }

    #[test]
    fn diff_fence_uses_diff_theme_roles() {
        let doc = MdDoc::parse("```diff\n+added line\n-removed line\n context\n```");
        let theme = Theme::dark();
        let lines = doc.to_lines(60, &theme);
        let texts: Vec<String> = lines.iter().map(line_text).collect();
        assert!(
            texts.iter().any(|t| t.contains("+ added line")),
            "diff add line missing: {texts:?}"
        );
        assert!(
            texts.iter().any(|t| t.contains("- removed line")),
            "diff del line missing: {texts:?}"
        );
        let mut saw_add = false;
        let mut saw_del = false;
        for line in &lines {
            for span in &line.spans {
                if span.content == "+ " {
                    assert_eq!(span.style.fg, Some(theme.diff.added));
                    assert_eq!(span.style.bg, Some(theme.diff.added_bg));
                    saw_add = true;
                }
                if span.content.contains("added line") {
                    // The marker carries the direction; body text keeps the
                    // reading ink so it stays legible on the tinted row.
                    assert_eq!(span.style.fg, Some(theme.text.primary));
                    assert_eq!(span.style.bg, Some(theme.diff.added_bg));
                }
                if span.content == "- " {
                    assert_eq!(span.style.fg, Some(theme.diff.removed));
                    assert_eq!(span.style.bg, Some(theme.diff.removed_bg));
                    saw_del = true;
                }
                if span.content.contains("removed line") {
                    // Same policy for removals: band means direction, body
                    // means code.
                    assert_eq!(span.style.fg, Some(theme.text.primary));
                    assert_eq!(span.style.bg, Some(theme.diff.removed_bg));
                }
            }
        }
        assert!(saw_add && saw_del, "diff roles not applied: {texts:?}");
    }

    #[test]
    fn https_link_is_underlined_without_osc_in_span_text() {
        let doc = MdDoc::parse("see [docs](https://example.com/path) please");
        let lines = doc.to_lines(80, &Theme::dark());
        let joined: String = lines
            .iter()
            .flat_map(|l| l.spans.iter().map(|s| s.content.to_string()))
            .collect();
        assert!(
            joined.contains("docs"),
            "link text must remain visible: {joined}"
        );
        // OSC 8 must NOT live in span content — inline write_line/truncate_to
        // replaces ESC with spaces and would paint the URL as garbage.
        assert!(
            !joined.contains('\u{1b}') && !joined.contains("]8;;"),
            "OSC sequences must not be embedded in Span text: {joined}"
        );
        let has_underline = lines.iter().any(|l| {
            l.spans.iter().any(|s| {
                s.content.contains("docs") && s.style.add_modifier.contains(Modifier::UNDERLINED)
            })
        });
        assert!(has_underline, "https links must be underlined: {joined}");
        assert!(
            joined.contains("see") && joined.contains("please"),
            "{joined}"
        );
    }

    #[test]
    fn bare_http_url_in_prose_is_underlined() {
        let theme = Theme::dark();
        let doc = MdDoc::parse("Local: http://localhost:3000 ready");
        let lines = doc.to_lines(80, &theme);
        let url = lines
            .iter()
            .flat_map(|l| l.spans.iter())
            .find(|s| s.content.contains("localhost:3000"))
            .expect("url span");
        assert!(
            url.style.add_modifier.contains(Modifier::UNDERLINED)
                && url.style.add_modifier.contains(Modifier::BOLD),
            "bare http URL must look like a link: {lines:?}"
        );
        assert_eq!(url.style.fg, Some(theme.accent.primary));
    }

    /// Admin-status copy with CJK punctuation and a free-standing URL in the
    /// closing sentence.
    #[test]
    fn admin_status_list_urls_are_accent_bold_underline() {
        let md = "\
管理后台已经在运行了，一切正常：

- 后端地址：http://localhost:8081（PID 87963，已运行中）
- 直接用浏览器打开 http://localhost:8081 就行了。
";
        let theme = Theme::dark();
        let lines = MdDoc::parse(md).to_lines(100, &theme);
        let urls: Vec<_> = lines
            .iter()
            .flat_map(|l| l.spans.iter())
            .filter(|s| s.content.contains("localhost:8081"))
            .collect();
        assert!(
            urls.len() >= 2,
            "expected glued + free-standing URLs: {lines:?}"
        );
        for s in urls {
            assert_eq!(s.style.fg, Some(theme.accent.primary), "span={s:?}");
            assert!(
                s.style.add_modifier.contains(Modifier::UNDERLINED)
                    && s.style.add_modifier.contains(Modifier::BOLD),
                "span={s:?}"
            );
        }
    }

    #[test]
    fn bare_url_glued_to_cjk_prefix_is_underlined() {
        // Real assistant copy: no space between fullwidth colon and the URL,
        // so word-split keeps one token. Click hit-testing finds the URL; the
        // layout path must style only the http(s) run, not the CJK prefix.
        let doc = MdDoc::parse("- 地址：http://localhost:8081");
        let lines = doc.to_lines(80, &Theme::dark());
        let url_span = lines
            .iter()
            .flat_map(|l| l.spans.iter())
            .find(|s| s.content.contains("localhost:8081"))
            .expect("url span present");
        assert!(
            url_span.style.add_modifier.contains(Modifier::UNDERLINED),
            "bare URL after CJK must look clickable: {lines:?}"
        );
        // Prefix prose must not inherit link styling.
        let prefix_underlined = lines.iter().flat_map(|l| l.spans.iter()).any(|s| {
            s.content.contains('地') && s.style.add_modifier.contains(Modifier::UNDERLINED)
        });
        assert!(!prefix_underlined, "CJK prefix must stay plain: {lines:?}");
    }

    #[test]
    fn bare_url_inside_code_is_not_link_styled() {
        let doc = MdDoc::parse("run `curl http://localhost:3000`");
        let lines = doc.to_lines(80, &Theme::dark());
        let underlined_url = lines.iter().flat_map(|l| l.spans.iter()).any(|s| {
            s.content.contains("localhost") && s.style.add_modifier.contains(Modifier::UNDERLINED)
        });
        assert!(
            !underlined_url,
            "URL inside inline code must not be link-styled: {lines:?}"
        );
    }

    fn non_space_inks(lines: &HighlightedLines) -> std::collections::HashSet<(u8, u8, u8)> {
        lines
            .iter()
            .flat_map(|line| line.iter())
            .filter(|(_, text)| text.chars().any(|c| !c.is_whitespace()))
            .map(|(rgb, _)| *rgb)
            .collect()
    }

    fn ink_of(lines: &HighlightedLines, needle: &str) -> Option<(u8, u8, u8)> {
        lines
            .iter()
            .flat_map(|line| line.iter())
            .find(|(_, text)| text.contains(needle))
            .map(|(rgb, _)| *rgb)
    }

    #[test]
    fn type_names_keep_their_own_ink() {
        // The theme's class ink, before the UI's semantic mapping. Without the
        // type-scope rules these tokens fall through to plain text.
        let class = (235, 203, 139);
        let ts = highlight_code_cached(
            "export type CurrencyCode = \"USD\";\nexport interface Entry {}\n",
            Some("ts"),
        );
        assert_eq!(ink_of(&ts, "CurrencyCode"), Some(class), "{ts:?}");
        assert_eq!(ink_of(&ts, "Entry"), Some(class), "{ts:?}");

        let go = highlight_code_cached("type Ledger struct {\n\tamount int\n}\n", Some("go"));
        assert_eq!(ink_of(&go, "Ledger"), Some(class), "{go:?}");
        assert_eq!(ink_of(&go, "int"), Some(class), "{go:?}");

        let rust = highlight_code_cached(
            "struct Ledger {\n    amount: Vec<u8>,\n}\nfn total() {\n    let x = 1;\n}\n",
            Some("rust"),
        );
        assert_eq!(ink_of(&rust, "Ledger"), Some(class), "{rust:?}");
        assert_eq!(ink_of(&rust, "Vec"), Some(class), "{rust:?}");
        // `let` also carries `storage.type.rust`; the rule must not repaint it.
        assert_ne!(ink_of(&rust, "let"), Some(class), "{rust:?}");
    }

    #[test]
    fn a_go_fence_gets_real_syntax_runs() {
        let lines = highlight_code_cached(
            "func add(a int) int {\n    // sum\n    return a + 42\n}\n",
            Some("go"),
        );
        let inks = non_space_inks(&lines);
        assert!(
            inks.len() >= 4,
            "Go fence has no syntax distinction ({inks:?}): {lines:?}"
        );
    }

    /// The languages the change request requires, by the token a fence or a
    /// file extension uses. Every one must resolve to a real grammar, not the
    /// plain-text fallback.
    const REQUIRED_SYNTAXES: &[(&str, &str)] = &[
        ("Go", "go"),
        ("Rust", "rs"),
        ("TypeScript", "ts"),
        ("TSX", "tsx"),
        ("JavaScript", "js"),
        ("Python", "py"),
        ("JSON", "json"),
        ("YAML", "yaml"),
        ("Shell", "sh"),
        ("SQL", "sql"),
        ("Markdown", "md"),
        ("HTML", "html"),
        ("CSS", "css"),
        ("C", "c"),
        ("C++", "cpp"),
        ("Java", "java"),
        ("Ruby", "rb"),
        ("PHP", "php"),
        ("Lua", "lua"),
        ("Perl", "pl"),
        ("Kotlin", "kt"),
        ("Swift", "swift"),
        ("C#", "cs"),
        ("Objective-C", "m"),
        ("Dockerfile", "Dockerfile"),
        ("Makefile", "Makefile"),
        ("TOML", "toml"),
        ("Diff", "diff"),
    ];

    #[test]
    fn bundled_syntaxes_cover_the_required_languages() {
        let ss = syntax_set();
        let plain = ss.find_syntax_plain_text();
        let mut missing = Vec::new();
        for (_name, token) in REQUIRED_SYNTAXES {
            match ss.find_syntax_by_token(token) {
                Some(syntax) if syntax.name != plain.name => {}
                _ => missing.push(format!("{_name} ({token})")),
            }
        }
        assert!(missing.is_empty(), "bundled grammars missing: {missing:?}");
        assert!(
            ss.syntaxes().len() >= 90,
            "the bundled set shrank to {} grammars",
            ss.syntaxes().len()
        );
    }

    #[test]
    fn syntax_set_is_initialized_once() {
        // The 213-grammar dump is ~1 MB of deserialized state; a per-render
        // reload would be both slow and leaky. The OnceLock must return the
        // same allocation on every call.
        assert!(std::ptr::eq(syntax_set(), syntax_set()));
        assert!(std::ptr::eq(theme_set(), theme_set()));
    }

    #[test]
    fn a_typescript_fence_gets_real_syntax_runs() {
        let lines = highlight_code_cached(
            "export interface Entry {\n  readonly amount: number;\n  label: \"cookie\";\n}\n",
            Some("ts"),
        );
        let inks = non_space_inks(&lines);
        assert!(
            inks.len() >= 3,
            "TypeScript fence has no syntax distinction ({inks:?}): {lines:?}"
        );
    }

    #[test]
    fn a_language_less_log_fence_stays_plain() {
        let lines = highlight_code_cached("+ server started\n- retry later\n", None);
        assert_eq!(
            non_space_inks(&lines).len(),
            1,
            "log text must not be guessed into code semantics: {lines:?}"
        );
    }

    const SHELL_SHAPED: &str = "if [ -f \"$HOME/token\" ]; then\n  echo 'ready'  # probe\nfi\n";

    #[test]
    fn an_unknown_code_language_falls_back_to_bash() {
        let lines = highlight_code_cached(SHELL_SHAPED, Some("notalanguage"));
        assert!(
            non_space_inks(&lines).len() >= 3,
            "unsupported code must still get generic code inks: {lines:?}"
        );
    }

    #[test]
    fn explicit_plain_tags_keep_logs_plain() {
        for tag in ["text", "log", "output", "console", "plain", "txt"] {
            let lines = highlight_code_cached(SHELL_SHAPED, Some(tag));
            assert_eq!(
                non_space_inks(&lines).len(),
                1,
                "`{tag}` asks for log text, not Bash: {lines:?}"
            );
        }
    }

    #[test]
    fn a_shebang_proves_untagged_content_is_code() {
        let lines = highlight_code_cached(&format!("#!/bin/bash\n{SHELL_SHAPED}"), None);
        assert!(
            non_space_inks(&lines).len() >= 3,
            "a shebang is explicit code evidence: {lines:?}"
        );
    }

    #[test]
    fn a_streaming_shebang_switches_grammar_instead_of_reusing_plain_state() {
        // The first frame has no shebang and reads as plain text. The next
        // frame completes it; the cached continuation must not carry the
        // plain parse state into the Bash block.
        let _ = highlight_code_cached("#!/bin", None);
        let lines = highlight_code_cached(&format!("#!/bin/bash\n{SHELL_SHAPED}"), None);
        assert!(
            non_space_inks(&lines).len() >= 3,
            "the completed shebang must re-resolve to Bash: {lines:?}"
        );
    }

    #[test]
    fn path_hints_resolve_whole_file_names_before_extensions() {
        assert_eq!(
            syntax_name_for_path("build/Makefile").as_deref(),
            Some("Makefile")
        );
        assert_eq!(
            syntax_name_for_path("deploy/Dockerfile").as_deref(),
            Some("Dockerfile")
        );
        assert_eq!(
            syntax_name_for_path("CMakeLists.txt").as_deref(),
            Some("CMake")
        );
        assert_eq!(
            syntax_name_for_path("crates/ledger/build.rs:17").as_deref(),
            Some("Rust")
        );
        assert_eq!(syntax_name_for_path("scripts/deploy.xyz"), None);
        assert_eq!(syntax_name_for_path("scripts/deploy"), None);
    }

    #[test]
    fn path_titled_fences_resolve_or_fall_back_without_guessing_logs() {
        let doc = MdDoc::parse("```src/ledger.rs\nfn total() -> i64 { 0 }\n```\n");
        let Some(MdBlock::Code { lang, .. }) = doc.blocks.first() else {
            panic!("code block missing: {:?}", doc.blocks);
        };
        assert_eq!(lang.as_deref(), Some("Rust"));

        let doc = MdDoc::parse("```scripts/deploy.xyz\nif [ -f x ]; then echo ok; fi\n```\n");
        let Some(MdBlock::Code { lang, .. }) = doc.blocks.first() else {
            panic!("code block missing: {:?}", doc.blocks);
        };
        assert_eq!(
            lang.as_deref(),
            Some("Bash"),
            "a file path proves this is code even without a known grammar"
        );

        let doc = MdDoc::parse("```\n+ server started\n```\n");
        let Some(MdBlock::Code { lang, .. }) = doc.blocks.first() else {
            panic!("code block missing: {:?}", doc.blocks);
        };
        assert_eq!(lang, &None, "an untitled fence is log content, not code");
    }

    #[test]
    fn path_hints_strip_a_line_suffix_and_know_tsx() {
        assert_eq!(
            syntax_name_for_path("internal/webhook.go:792").as_deref(),
            Some("Go"),
            "a located path must still resolve its grammar"
        );
        assert!(
            syntax_name_for_path("src/App.tsx").is_some(),
            "TSX is part of the bundled set"
        );
    }

    /// A React component with imports, exports, a function component, JSX tags,
    /// JSX attributes, strings and a JS expression. The bundled fancy-regex
    /// build has no JSX grammar, so this is the JavaScript fallback path.
    const JSX_COMPONENT: &str = "\
import React, { useState } from \"react\";

// Ledger badge rendered in the header.
export function LedgerBadge({ total, currency = \"USD\" }) {
  const [open, setOpen] = useState(false);
  const label = `${currency} ${total.toFixed(2)}`;
  return (
    <button className=\"badge\" onClick={() => setOpen(!open)}>
      {open ? <span title=\"Settled\">{label}</span> : null}
    </button>
  );
}
";

    #[test]
    fn jsx_paths_resolve_to_the_javascript_grammar_not_bash() {
        assert_eq!(
            syntax_name_for_path("src/App.jsx").as_deref(),
            Some("JavaScript"),
            "the bundled set has no JSX grammar, so .jsx must fall back to JavaScript"
        );
        assert_eq!(
            syntax_name_for_path("src/App.js").as_deref(),
            Some("JavaScript")
        );
        assert_eq!(
            syntax_name_for_path("src/App.ts").as_deref(),
            Some("TypeScript")
        );
        assert_eq!(
            syntax_name_for_path("src/App.tsx").as_deref(),
            Some("TypeScriptReact")
        );
        assert_eq!(syntax_name_for_path("scripts/deploy.xyz"), None);
    }

    #[test]
    fn jsx_fence_aliases_resolve_to_the_javascript_grammar() {
        let ss = syntax_set();
        for alias in ["jsx", "javascriptreact", "react"] {
            assert_eq!(
                resolved_syntax(ss, Some(alias), "").name,
                "JavaScript",
                "`{alias}` must not fall back to Bash"
            );
        }
        assert_eq!(resolved_syntax(ss, Some("js"), "").name, "JavaScript");
        assert_eq!(resolved_syntax(ss, Some("tsx"), "").name, "TypeScriptReact");
        assert_eq!(
            resolved_syntax(ss, Some("notalanguage"), "").name,
            ss.find_syntax_by_token("bash").unwrap().name,
            "genuinely unknown code still gets the generic code fallback"
        );
    }

    #[test]
    fn a_jsx_component_highlights_exactly_like_javascript() {
        let jsx = highlight_code_cached(JSX_COMPONENT, Some("jsx"));
        let js = highlight_code_cached(JSX_COMPONENT, Some("js"));
        let bash = highlight_code_cached(JSX_COMPONENT, Some("bash"));
        assert_eq!(
            *jsx, *js,
            "the JSX alias must select the JavaScript grammar"
        );
        assert_ne!(
            *jsx, *bash,
            "JSX must not be parsed by the generic Bash fallback"
        );
        assert!(
            non_space_inks(&jsx).len() >= 3,
            "JSX must read as code, not flat text: {jsx:?}"
        );
        assert!(
            ink_of(&jsx, "Ledger badge").is_some(),
            "the comment lost its ink: {jsx:?}"
        );
    }

    #[test]
    fn highlight_cache_memoizes_identical_blocks() {
        // Same `(lang, code)` must be the SAME highlighted value, not merely an
        // equal one: `Arc::ptr_eq` proves the second call reused the cache
        // instead of re-running syntect. Content is unique to this test so a
        // parallel test cannot pre-populate the entry.
        let code = "fn cache_memoize_probe_alpha() { let x = 42; }\n";
        let first = highlight_code_cached(code, Some("rust"));
        let second = highlight_code_cached(code, Some("rust"));
        assert!(Arc::ptr_eq(&first, &second));
    }

    #[test]
    fn highlight_cache_distinguishes_language_and_content() {
        let code_a = "let cache_distinct_probe = \"alpha\";\n";
        let code_b = "let cache_distinct_probe = \"beta\";\n";
        let rust = highlight_code_cached(code_a, Some("rust"));
        let json = highlight_code_cached(code_a, Some("json"));
        let other = highlight_code_cached(code_b, Some("rust"));
        assert!(!Arc::ptr_eq(&rust, &json), "language is part of the key");
        assert!(!Arc::ptr_eq(&rust, &other), "content is part of the key");
    }

    #[test]
    fn highlight_cache_eviction_is_bounded_and_never_wrong() {
        // Overflow the entry bound, then re-request the ORIGINAL block: either
        // it is still cached (still correct) or it is recomputed (still
        // correct, because the value is a pure function of the key).
        let probe = highlight_code_cached("fn bounded_probe_zero() {}\n", Some("rust"));
        for i in 0..(HIGHLIGHT_CACHE_MAX_ENTRIES + 32) {
            let code = format!("fn bounded_probe_{i}() {{ let v = {i}; }}\n");
            let _ = highlight_code_cached(&code, Some("rust"));
        }
        let again = highlight_code_cached("fn bounded_probe_zero() {}\n", Some("rust"));
        assert_eq!(
            *probe, *again,
            "recomputed output must match the cached one"
        );
        assert!(
            highlight_cache().lock().unwrap().entries.len() <= HIGHLIGHT_CACHE_MAX_ENTRIES,
            "entry bound must hold"
        );
    }

    /// The projection contract: a `Line` produced from model text contains
    /// only printable cell text. A raw `\t` reaches a ratatui cell; the
    /// backend prints it verbatim and the terminal expands it to its next tab
    /// stop while ratatui's cursor model advanced one column — every later
    /// cell on that row lands somewhere the buffer model does not expect, and
    /// the diff cannot repair cells it thinks are already correct. That is the
    /// reported ghosting. Other C0 controls are worse: `\r` rewinds the
    /// cursor and ESC starts an escape sequence.
    #[test]
    fn projected_markdown_never_contains_control_cells() {
        let cases = [
            (
                "tab-indented code",
                "```go\nfunc main() {\n\tfmt.Println(\"hi\")\n}\n```",
            ),
            ("tab in prose", "a\tb"),
            ("tab in inline code", "run `a\tb` now"),
            ("carriage return", "a\rb"),
            ("escape sequence", "a\u{1b}[31mred\u{1b}[0m"),
            ("tab in table cell", "| a | b |\n|---|---|\n| x\ty | z |"),
            ("tab in quote", "> a\tb"),
        ];
        for (name, src) in cases {
            let lines = MdDoc::parse(src).to_lines(40, &Theme::no_color());
            for line in &lines {
                for span in &line.spans {
                    let bad: Vec<char> = span
                        .content
                        .chars()
                        .filter(|c| c.is_control() || *c == '\t')
                        .collect();
                    assert!(
                        bad.is_empty(),
                        "{name}: span {:?} carries control cells {bad:?}",
                        span.content
                    );
                }
            }
        }
    }

    /// The same contract over the report's real mid-stream answer, including
    /// its tab-indented Go heredoc.
    #[test]
    fn the_reported_streaming_answer_has_no_control_cells() {
        let src = include_str!("../../../../testdata/tui_render_truth/streaming_answer.md");
        for width in [40usize, 80, 116, 120] {
            let lines = MdDoc::parse(src).to_lines(width, &Theme::no_color());
            for line in &lines {
                for span in &line.spans {
                    assert!(
                        !span.content.chars().any(|c| c.is_control()),
                        "width {width}: {:?} carries a control cell",
                        span.content
                    );
                }
            }
        }
    }
}
