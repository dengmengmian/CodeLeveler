//! The Composer: a self-authored multiline text editor.
//!
//! Not a Readline/Reedline wrapper . All positions are
//! **grapheme** indices, never byte offsets, so Chinese, emoji, and combining
//! marks edit and cursor correctly . Display columns are computed with
//! Unicode width, so full-width characters occupy two cells.

use leveler_client_protocol::AttachmentRef;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

/// Collapse multi-line / bulk pastes into a one-line chip once either threshold
/// is hit. Kept low so a typical 5–12 line snippet folds.
const PASTE_PLACEHOLDER_MIN_CHARS: usize = 200;
const PASTE_PLACEHOLDER_MIN_LINES: usize = 5;

/// Count graphemes in a string.
fn grapheme_count(s: &str) -> usize {
    s.graphemes(true).count()
}

/// Byte offset where the `g`-th grapheme starts (or `s.len()` if `g` is the end).
fn byte_of_grapheme(s: &str, g: usize) -> usize {
    s.grapheme_indices(true)
        .nth(g)
        .map(|(i, _)| i)
        .unwrap_or(s.len())
}

/// Text pasted, recalled from history or inserted from a file becomes terminal
/// cells verbatim. A tab is printed as a tab (the terminal jumps to its next
/// stop while the renderer counted one column) and an escape byte starts a
/// terminal sequence, so both corrupt every cell painted after them on the
/// row. Normalise at the composer's input boundary — before the buffer, the
/// caret measurement and the wrapped rows ever see the text — exactly as the
/// transcript projection does. CR is a line break for pasted text; other
/// controls flatten to a space; tabs expand to the same 8-column stops.
fn normalize_input_text(s: &str) -> String {
    let normalized = s.replace("\r\n", "\n").replace('\r', "\n");
    crate::render::text::sanitize_terminal_text(&normalized).into_owned()
}

/// The grapheme index of `byte`: how many graphemes begin before it.
///
/// This is where a cursor may come from after a mutation, because it is a count
/// of real grapheme starts inside the buffer: it always lands on a boundary and
/// can never exceed the grapheme count. Counting the graphemes an insertion
/// *added* is a different number, and the wrong one whenever the inserted text
/// joins the cluster beside it — a combining mark, the base it attaches to, a
/// second regional indicator, an emoji modifier, a ZWJ. `e` then `U+0301` is two
/// insertions of one grapheme each and one grapheme of text; a cursor that
/// believed the sum would point between the two halves of a cluster that the
/// segmenter reports as one, and every later edit at that cursor would be off
/// by one.
///
/// A byte inside a cluster resolves to the boundary after it: the cursor rests
/// after the whole thing that was just written.
fn grapheme_index_of(s: &str, byte: usize) -> usize {
    let byte = byte.min(s.len());
    s.grapheme_indices(true)
        .take_while(|(i, _)| *i < byte)
        .count()
}

/// The image-token template when none has been set: `[image #1]`.
const DEFAULT_IMAGE_TOKEN: &str = "[image #{}]";
const DEFAULT_FILE_TOKEN: &str = "[file #{}]";

/// A multiline text buffer with a grapheme cursor and input history.
#[derive(Debug, Clone)]
pub struct Composer {
    buffer: String,
    undo: Vec<EditSnapshot>,
    edit_group_depth: usize,
    edit_group_recorded: bool,
    redo: Vec<EditSnapshot>,
    killed: String,
    edit_attachments: Vec<AttachmentRef>,
    restored_attachments: Option<Vec<AttachmentRef>>,
    /// Cursor position as a grapheme index in `[0, len]`.
    cursor: usize,
    history: Vec<String>,
    /// `Some(i)` while browsing history; `None` when editing the live buffer.
    history_index: Option<usize>,
    /// The live draft, stashed while browsing history so it can be restored.
    stash: Option<String>,
    pending_pastes: Vec<PendingPaste>,
    file_references: Vec<FileReference>,
    /// How an attached image is written into the sentence, e.g. `[图片 #{}]`.
    /// The token is ordinary text — it is what the user reads AND what the
    /// model receives — but it edits as one unit, and its number is its
    /// position among the tokens, which is the index of the image it names.
    image_token: String,
    /// Presentation-only names for pasted local files. The full path remains
    /// in `FileReference::content` and is restored by `canonical_text()`.
    file_token: String,
}

impl Default for Composer {
    fn default() -> Self {
        Self {
            buffer: String::new(),
            undo: Vec::new(),
            edit_group_depth: 0,
            edit_group_recorded: false,
            redo: Vec::new(),
            killed: String::new(),
            edit_attachments: Vec::new(),
            restored_attachments: None,
            cursor: 0,
            history: Vec::new(),
            history_index: None,
            stash: None,
            pending_pastes: Vec::new(),
            file_references: Vec::new(),
            image_token: DEFAULT_IMAGE_TOKEN.to_string(),
            file_token: DEFAULT_FILE_TOKEN.to_string(),
        }
    }
}

/// Split a token template into the text before and after its number.
fn token_affixes(template: &str) -> (&str, &str) {
    template.split_once("{}").unwrap_or((template, ""))
}

/// Byte spans of every well-formed image token in `s`, with the number each
/// carries, in buffer order. Text that merely looks like the start of one is
/// skipped, not guessed at.
pub(crate) fn scan_image_tokens(s: &str, template: &str) -> Vec<(std::ops::Range<usize>, usize)> {
    let (prefix, suffix) = token_affixes(template);
    if prefix.is_empty() {
        return Vec::new();
    }
    let mut found = Vec::new();
    let mut from = 0usize;
    while let Some(rel) = s[from..].find(prefix) {
        let start = from + rel;
        let digits_at = start + prefix.len();
        let digits: String = s[digits_at..]
            .chars()
            .take_while(char::is_ascii_digit)
            .collect();
        // Resume past this prefix either way: a broken token must not hide a
        // good one that follows it.
        from = digits_at;
        if digits.is_empty() || !s[digits_at + digits.len()..].starts_with(suffix) {
            continue;
        }
        let end = digits_at + digits.len() + suffix.len();
        if let Ok(number) = digits.parse::<usize>() {
            found.push((start..end, number));
            from = end;
        }
    }
    found
}

#[derive(Debug, Clone, PartialEq)]
struct PendingPaste {
    placeholder: String,
    content: String,
}

#[derive(Debug, Clone, PartialEq)]
struct FileReference {
    placeholder: String,
    content: String,
    name: String,
}

const EDIT_HISTORY_LIMIT: usize = 100;
const EDIT_HISTORY_BYTES: usize = 8 * 1024 * 1024;

#[derive(Debug, Clone)]
struct EditSnapshot {
    buffer: String,
    cursor: usize,
    pastes: Vec<PendingPaste>,
    files: Vec<FileReference>,
    attachments: Vec<AttachmentRef>,
}
impl EditSnapshot {
    fn bytes(&self) -> usize {
        self.buffer.len()
            + self
                .pastes
                .iter()
                .map(|p| p.placeholder.len() + p.content.len())
                .sum::<usize>()
            + self
                .files
                .iter()
                .map(|f| f.placeholder.len() + f.content.len() + f.name.len())
                .sum::<usize>()
            + self
                .attachments
                .iter()
                .map(|a| a.name.len() + a.mime_type.len() + a.sha256.len() + 128)
                .sum::<usize>()
    }
}
fn push_edit_snapshot(stack: &mut Vec<EditSnapshot>, snapshot: EditSnapshot) {
    stack.push(snapshot);
    while stack.len() > EDIT_HISTORY_LIMIT
        || stack.iter().map(EditSnapshot::bytes).sum::<usize>() > EDIT_HISTORY_BYTES
    {
        stack.remove(0);
    }
}

impl Composer {
    pub fn new() -> Self {
        Self::default()
    }

    // ---- inspection ---------------------------------------------------------

    /// The current text.
    pub fn text(&self) -> &str {
        &self.buffer
    }

    pub fn is_empty(&self) -> bool {
        self.buffer.is_empty()
    }

    /// Number of graphemes in the buffer.
    pub fn len(&self) -> usize {
        grapheme_count(&self.buffer)
    }

    /// Cursor position as a grapheme index.
    pub fn cursor(&self) -> usize {
        self.cursor
    }

    /// Text before the cursor, used by completion providers.
    pub fn text_before_cursor(&self) -> &str {
        &self.buffer[..byte_of_grapheme(&self.buffer, self.cursor)]
    }

    /// Cursor position as a byte offset into [`Self::text`]. Completion
    /// providers index their replacement ranges in bytes.
    pub fn cursor_byte(&self) -> usize {
        byte_of_grapheme(&self.buffer, self.cursor)
    }

    /// Replace a byte range and place the cursor after the replacement.
    /// Completion is the only caller; it never edits a paste/file chip.
    pub fn replace_byte_range(&mut self, start: usize, end: usize, replacement: &str) {
        if start > end
            || end > self.buffer.len()
            || !self.buffer.is_char_boundary(start)
            || !self.buffer.is_char_boundary(end)
        {
            return;
        }
        self.begin_edit();
        self.buffer.replace_range(start..end, replacement);
        self.cursor = grapheme_index_of(&self.buffer, start + replacement.len());
    }

    /// Logical lines (split on `\n`), for rendering.
    pub fn lines(&self) -> Vec<&str> {
        self.buffer.split('\n').collect()
    }

    /// Number of logical lines (at least 1).
    pub fn line_count(&self) -> usize {
        self.buffer.split('\n').count()
    }

    fn is_multiline(&self) -> bool {
        self.buffer.contains('\n')
    }

    /// Cursor as `(row, display_col)` where `row` is the logical line index and
    /// `display_col` is the sum of Unicode display widths before the cursor on
    /// that row. Used to place the terminal cursor .
    pub fn cursor_row_col_display(&self) -> (usize, usize) {
        let mut row = 0;
        let mut col_start_byte = 0;
        let cursor_byte = byte_of_grapheme(&self.buffer, self.cursor);
        // Find the start of the line the cursor is on.
        for (i, ch) in self.buffer.char_indices() {
            if i >= cursor_byte {
                break;
            }
            if ch == '\n' {
                row += 1;
                col_start_byte = i + 1;
            }
        }
        let col = self.buffer[col_start_byte..cursor_byte].width();
        (row, col)
    }

    // ---- editing ------------------------------------------------------------

    /// Insert text at the cursor. Painted rows have to agree with what the
    /// terminal prints, so CR becomes a line break and tabs/controls are
    /// normalised (see [`normalize_input_text`]).
    pub fn insert_str(&mut self, s: &str) {
        if s.is_empty() {
            return;
        }
        self.begin_edit();
        self.insert_unrecorded(&normalize_input_text(s));
    }

    fn insert_unrecorded(&mut self, s: &str) {
        let normalized = s.replace("\r\n", "\n").replace('\r', "\n");
        let at = byte_of_grapheme(&self.buffer, self.cursor);
        self.buffer.insert_str(at, &normalized);
        self.cursor = grapheme_index_of(&self.buffer, at + normalized.len());
    }

    /// Insert pasted text. Large pastes are represented by a short placeholder
    /// in the editor and expanded back to the original text on submission.
    pub fn insert_paste(&mut self, s: &str) {
        let normalized = normalize_input_text(s);
        let chars = normalized.chars().count();
        let lines = normalized.lines().count().max(1);
        if chars < PASTE_PLACEHOLDER_MIN_CHARS && lines < PASTE_PLACEHOLDER_MIN_LINES {
            self.insert_str(&normalized);
            return;
        }

        self.begin_edit();
        let id = self.pending_pastes.len() + 1;
        // Match common agent TUIs: short chip, unique when multiple pastes stack.
        let placeholder = if id == 1 {
            format!("[Pasted: {lines} lines]")
        } else {
            format!("[Pasted: {lines} lines #{id}]")
        };
        self.pending_pastes.push(PendingPaste {
            placeholder: placeholder.clone(),
            content: normalized,
        });
        self.insert_unrecorded(&placeholder);
    }

    /// Insert a compact local-file reference while retaining the exact pasted
    /// path for submission. This is presentation, not an uploaded attachment.
    pub fn insert_file_reference(&mut self, content: &str, name: &str) {
        self.begin_edit();
        self.reconcile_file_references();
        let number = self.file_references.len() + 1;
        let placeholder = self.file_token.replace("{}", &number.to_string());
        self.file_references.push(FileReference {
            placeholder: placeholder.clone(),
            content: content.to_string(),
            name: name.to_string(),
        });
        self.insert_unrecorded(&placeholder);
    }

    /// Names of file references whose tokens are still present in the draft.
    pub fn file_reference_summaries(&self) -> Vec<String> {
        self.file_references
            .iter()
            .filter(|reference| self.buffer.contains(&reference.placeholder))
            .map(|reference| reference.name.clone())
            .collect()
    }

    pub fn file_reference_count(&self) -> usize {
        self.file_reference_summaries().len()
    }

    /// Drop broken/deleted file tokens and renumber the survivors in visual
    /// order. Their original path remains paired with the token throughout.
    pub fn reconcile_file_references(&mut self) {
        let mut active: Vec<_> = self
            .file_references
            .iter()
            .filter_map(|reference| {
                self.buffer.find(&reference.placeholder).map(|start| {
                    (
                        start..start + reference.placeholder.len(),
                        reference.clone(),
                    )
                })
            })
            .collect();
        active.sort_by_key(|(range, _)| range.start);
        if active.is_empty() {
            self.file_references.clear();
            return;
        }

        let cursor_byte = byte_of_grapheme(&self.buffer, self.cursor);
        let mut out = String::with_capacity(self.buffer.len());
        let mut kept = Vec::with_capacity(active.len());
        let mut moved = None;
        let mut last = 0;
        for (position, (range, mut reference)) in active.into_iter().enumerate() {
            if moved.is_none() && cursor_byte <= range.start {
                moved = Some(out.len() + cursor_byte.saturating_sub(last));
            }
            out.push_str(&self.buffer[last..range.start]);
            let placeholder = self.file_token.replace("{}", &(position + 1).to_string());
            out.push_str(&placeholder);
            if moved.is_none() && cursor_byte < range.end {
                moved = Some(out.len());
            }
            reference.placeholder = placeholder;
            kept.push(reference);
            last = range.end;
        }
        let tail = out.len();
        out.push_str(&self.buffer[last..]);
        let moved = moved
            .unwrap_or_else(|| tail + cursor_byte.saturating_sub(last))
            .min(out.len());
        self.file_references = kept;
        self.rewrite(out, moved);
    }

    pub fn insert_char(&mut self, c: char) {
        let mut buf = [0u8; 4];
        self.insert_str(c.encode_utf8(&mut buf));
    }

    /// Apply one of the editing keys, and report whether it was one.
    ///
    /// This is the editor's own keymap. A key that edits a draft has to mean the
    /// same thing on every surface that shows this editor, so the mapping lives
    /// with the editor instead of being restated by each host. `false` means the
    /// key is not an editing key and belongs to the host's contract — Enter,
    /// Esc, Tab, an arrow that moves a list, a modifier the host claimed first.
    ///
    /// `Ctrl+A` / `Ctrl+E` also arrive as the raw `SOH` / `ENQ` codes from
    /// terminals without the Kitty keyboard protocol, which is why both forms
    /// are matched.
    pub fn apply_editing_key(&mut self, key: KeyEvent) -> bool {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        match key.code {
            KeyCode::Char('z' | 'Z')
                if ctrl
                    && (key.modifiers.contains(KeyModifiers::SHIFT)
                        || key.code == KeyCode::Char('Z')) =>
            {
                self.redo();
            }
            KeyCode::Char('z') if alt => {
                self.redo();
            }
            KeyCode::Char('z') if ctrl => {
                self.undo();
            }
            KeyCode::Char('y') if ctrl => self.yank(),
            KeyCode::Char('a') if ctrl => self.move_to_line_start(),
            KeyCode::Char('\u{1}') => self.move_to_line_start(),
            KeyCode::Char('e') if ctrl => self.move_to_line_end(),
            KeyCode::Char('\u{5}') => self.move_to_line_end(),
            KeyCode::Char('u') if ctrl => self.kill_to_line_start(),
            KeyCode::Char('k') if ctrl => self.kill_to_line_end(),
            KeyCode::Char('w') if ctrl => self.delete_word_back(),
            KeyCode::Char('b') if alt => self.move_word_left(),
            KeyCode::Char('f') if alt => self.move_word_right(),
            KeyCode::Left if alt => self.move_word_left(),
            KeyCode::Right if alt => self.move_word_right(),
            KeyCode::Left => self.move_left(),
            KeyCode::Right => self.move_right(),
            KeyCode::Home => self.move_to_line_start(),
            KeyCode::End => self.move_to_line_end(),
            KeyCode::Backspace if alt => self.delete_word_back(),
            KeyCode::Backspace | KeyCode::Char('\u{8}') | KeyCode::Char('\u{7f}') => {
                self.backspace()
            }
            KeyCode::Delete => self.delete(),
            KeyCode::Char(c) if !ctrl && !alt && !c.is_control() => self.insert_char(c),
            _ => return false,
        }
        true
    }

    /// Replace the whitespace-delimited token immediately before the cursor.
    pub fn replace_token_before_cursor(&mut self, replacement: &str) {
        self.begin_edit();
        let end = byte_of_grapheme(&self.buffer, self.cursor);
        let start = self.buffer[..end]
            .char_indices()
            .rev()
            .find(|(_, ch)| ch.is_whitespace())
            .map(|(index, ch)| index + ch.len_utf8())
            .unwrap_or(0);
        self.buffer.replace_range(start..end, replacement);
        self.cursor = grapheme_index_of(&self.buffer, start + replacement.len());
    }

    /// Insert a newline (soft submit: `Ctrl+J` / `Alt+Enter`, ).
    pub fn newline(&mut self) {
        self.insert_char('\n');
    }

    /// Delete the grapheme before the cursor — or, when that grapheme is part
    /// of an image token, the whole token. Half a token names nothing.
    pub fn backspace(&mut self) {
        if self.cursor == 0 {
            return;
        }
        self.begin_edit();
        if let Some(range) = self.token_across(true) {
            self.cut_token(range);
            return;
        }
        let start = byte_of_grapheme(&self.buffer, self.cursor - 1);
        let end = byte_of_grapheme(&self.buffer, self.cursor);
        self.buffer.replace_range(start..end, "");
        self.cursor -= 1;
    }

    /// Delete the grapheme at the cursor, or the whole image token it is in.
    pub fn delete(&mut self) {
        if self.cursor >= self.len() {
            return;
        }
        self.begin_edit();
        if let Some(range) = self.token_across(false) {
            self.cut_token(range);
            return;
        }
        let start = byte_of_grapheme(&self.buffer, self.cursor);
        let end = byte_of_grapheme(&self.buffer, self.cursor + 1);
        self.buffer.replace_range(start..end, "");
    }

    /// Remove an image token, and the single space it brought in with it, so
    /// deleting a picture does not leave a gap in the sentence.
    fn cut_token(&mut self, range: std::ops::Range<usize>) {
        let mut end = range.end;
        if self.buffer[end..].starts_with(' ') {
            end += 1;
        }
        let mut text = self.buffer.clone();
        text.replace_range(range.start..end, "");
        self.rewrite(text, range.start);
    }

    /// Delete the whitespace-delimited word before the cursor (`Ctrl+W`).
    ///
    /// An image token carries a space of its own, so a word delete that walked
    /// into one would leave `[图片 ` behind — a name for nothing. The token is
    /// one word.
    pub fn delete_word_back(&mut self) {
        if self.cursor == 0 {
            return;
        }
        self.begin_edit();
        if let Some(range) = self.token_across(true) {
            self.cut_token(range);
            return;
        }
        let graphs: Vec<&str> = self.buffer.graphemes(true).collect();
        let mut start = self.cursor;
        // Skip trailing whitespace.
        while start > 0 && graphs[start - 1].trim().is_empty() {
            start -= 1;
        }
        // Skip the word.
        while start > 0 && !graphs[start - 1].trim().is_empty() {
            start -= 1;
        }
        let from = byte_of_grapheme(&self.buffer, start);
        let to = byte_of_grapheme(&self.buffer, self.cursor);
        self.remember_kill(from, to);
        self.buffer.replace_range(from..to, "");
        self.cursor = start;
    }

    // ---- cursor movement ----------------------------------------------------

    /// ← one grapheme, or one whole image token: the cursor never rests INSIDE
    /// `[图片 #1]`, where typing would break the name of a real attachment.
    /// Either edge of a token is a place to stand; the middle is not.
    pub fn move_left(&mut self) {
        self.cursor = self.cursor.saturating_sub(1);
        if let Some(range) = self.token_interior() {
            self.cursor = grapheme_count(&self.buffer[..range.start]);
        }
    }

    pub fn move_right(&mut self) {
        if self.cursor < self.len() {
            self.cursor += 1;
        }
        if let Some(range) = self.token_interior() {
            self.cursor = grapheme_count(&self.buffer[..range.end]);
        }
    }

    /// `Option+←` / `Meta+b`: move to the start of the previous word.
    ///
    /// Word boundaries are whitespace-delimited, exactly as `delete_word_back`
    /// walks them, and the step counts graphemes, so a CJK or emoji word moves
    /// as one unit. Like `move_left`/`move_right`, the cursor never rests
    /// inside an image token: a boundary that lands there snaps to the edge.
    pub fn move_word_left(&mut self) {
        let graphs: Vec<&str> = self.buffer.graphemes(true).collect();
        let mut start = self.cursor;
        while start > 0 && graphs[start - 1].trim().is_empty() {
            start -= 1;
        }
        while start > 0 && !graphs[start - 1].trim().is_empty() {
            start -= 1;
        }
        self.cursor = start;
        if let Some(range) = self.token_interior() {
            self.cursor = grapheme_count(&self.buffer[..range.start]);
        }
    }

    /// `Option+→` / `Meta+f`: move to the end of the next word.
    ///
    /// The mirror of [`Composer::move_word_left`], with the same
    /// grapheme-safe, token-aware rules.
    pub fn move_word_right(&mut self) {
        let graphs: Vec<&str> = self.buffer.graphemes(true).collect();
        let mut end = self.cursor;
        while end < graphs.len() && graphs[end].trim().is_empty() {
            end += 1;
        }
        while end < graphs.len() && !graphs[end].trim().is_empty() {
            end += 1;
        }
        self.cursor = end;
        if let Some(range) = self.token_interior() {
            self.cursor = grapheme_count(&self.buffer[..range.end]);
        }
    }

    /// Move to the start of the current logical line (`Home` / `Ctrl+A`).
    pub fn move_to_line_start(&mut self) {
        self.cursor = self.line_bounds().0;
    }

    /// Move to the end of the current logical line (`End` / `Ctrl+E`).
    pub fn move_to_line_end(&mut self) {
        self.cursor = self.line_bounds().1;
    }

    /// `Up`: move up a line in a multiline buffer; on the first line (or when
    /// single-line) browse submission history backward.
    pub fn up(&mut self) {
        if self.is_multiline() {
            let (row, _) = self.cursor_row_col_display();
            if row > 0 {
                self.move_vertical(-1);
                return;
            }
        }
        self.history_prev();
    }

    /// `Down`: move down a line in a multiline buffer; on the last line while
    /// browsing history (or when single-line) step history forward / restore draft.
    pub fn down(&mut self) {
        if self.is_multiline() {
            let (row, _) = self.cursor_row_col_display();
            if row + 1 < self.line_count() {
                self.move_vertical(1);
                return;
            }
            // Last line of a multi-line history entry → next history / draft.
            if self.history_index.is_some() {
                self.history_next();
            }
            return;
        }
        self.history_next();
    }

    /// Whether there is at least one submission to recall with ↑.
    pub fn has_history(&self) -> bool {
        !self.history.is_empty()
    }

    /// True while ↑/↓ is stepping through history (draft is stashed).
    pub fn is_browsing_history(&self) -> bool {
        self.history_index.is_some()
    }

    /// Delete from the cursor to the end of the line (`Ctrl+K`).
    pub fn kill_to_line_end(&mut self) {
        let (_, end) = self.line_bounds();
        if self.cursor == end {
            return;
        }
        self.begin_edit();
        let from = byte_of_grapheme(&self.buffer, self.cursor);
        let to = byte_of_grapheme(&self.buffer, end);
        self.remember_kill(from, to);
        self.buffer.replace_range(from..to, "");
    }

    /// Delete from the start of the line to the cursor (`Ctrl+U`).
    pub fn kill_to_line_start(&mut self) {
        let (start, _) = self.line_bounds();
        if self.cursor == start {
            return;
        }
        self.begin_edit();
        let from = byte_of_grapheme(&self.buffer, start);
        let to = byte_of_grapheme(&self.buffer, self.cursor);
        self.remember_kill(from, to);
        self.buffer.replace_range(from..to, "");
        self.cursor = start;
    }

    /// Grapheme indices of the current line's start and end (excluding `\n`).
    fn line_bounds(&self) -> (usize, usize) {
        let graphs: Vec<&str> = self.buffer.graphemes(true).collect();
        let mut start = self.cursor;
        while start > 0 && graphs[start - 1] != "\n" {
            start -= 1;
        }
        let mut end = self.cursor;
        while end < graphs.len() && graphs[end] != "\n" {
            end += 1;
        }
        (start, end)
    }

    /// Move the cursor up/down one logical line, keeping the grapheme column.
    fn move_vertical(&mut self, delta: isize) {
        let graphs: Vec<&str> = self.buffer.graphemes(true).collect();
        // Split into lines of grapheme index ranges.
        let mut lines: Vec<(usize, usize)> = Vec::new();
        let mut start = 0;
        for (i, g) in graphs.iter().enumerate() {
            if *g == "\n" {
                lines.push((start, i));
                start = i + 1;
            }
        }
        lines.push((start, graphs.len()));

        // Locate current line + column.
        let (mut cur_line, mut col) = (0, 0);
        for (li, (s, e)) in lines.iter().enumerate() {
            if self.cursor >= *s && self.cursor <= *e {
                cur_line = li;
                col = self.cursor - s;
                break;
            }
        }
        let target = cur_line as isize + delta;
        if target < 0 || target as usize >= lines.len() {
            return;
        }
        let (s, e) = lines[target as usize];
        self.cursor = (s + col).min(e);
    }

    // ---- history ------------------------------------------------------------

    /// The buffer with paste placeholders expanded back to their real content.
    /// `text()` is presentation (chips stay chips); THIS is the canonical form
    /// that submission paths must use — a placeholder is never user content.
    /// Each pending paste replaces its chip once, oldest first.
    pub fn canonical_text(&self) -> String {
        self.expand_placeholders(&self.buffer)
    }

    /// Draft that belongs on disk while ↑ may be showing an older line.
    ///
    /// Submission keeps using [`Self::canonical_text`], which is the visible
    /// buffer, so Enter during history browse still sends that history line.
    /// Quit and session-draft persistence use this instead: the unsent draft
    /// was stashed when browse started, and a paste chip in that stash has to
    /// expand to the text the user actually holds.
    pub fn persisted_text(&self) -> String {
        match self.history_index {
            Some(_) => self.expand_placeholders(self.stash.as_deref().unwrap_or("")),
            None => self.canonical_text(),
        }
    }

    fn expand_placeholders(&self, source: &str) -> String {
        let mut text = source.to_string();
        for paste in &self.pending_pastes {
            text = text.replacen(&paste.placeholder, &paste.content, 1);
        }
        for reference in &self.file_references {
            text = text.replacen(&reference.placeholder, &reference.content, 1);
        }
        text
    }

    /// Take the buffer for submission: clears it and records it in history
    /// (skipping empty and consecutive-duplicate entries, ).
    pub fn take(&mut self) -> String {
        self.take_recording(None)
    }

    /// Take a local shell command. The history entry keeps the `! ` mode
    /// marker so recalling it restores Shell Mode, while the returned command
    /// never contains the marker.
    pub fn take_shell(&mut self) -> String {
        let text = self.canonical_text();
        self.take_recording(Some(&format!("! {}", text.trim())))
    }

    pub(crate) fn take_recording(&mut self, history_entry: Option<&str>) -> String {
        let text = self.clear_after_submit();
        let entry = history_entry
            .map(str::to_string)
            .unwrap_or_else(|| text.clone());
        let trimmed = entry.trim();
        if !trimmed.is_empty() && self.history.last().map(|h| h.as_str()) != Some(entry.as_str()) {
            self.history.push(entry);
        }
        text
    }

    /// Take a submission that must not become a recallable history entry.
    ///
    /// The history is the user's own words, replayed into the composer by ↑.
    /// A reviewed credential submission has no such words to replay: its
    /// display form is a length mask (`•••••• (N chars)`) and its capture form
    /// is a placeholder. Recording either would make recall produce text the
    /// user never typed and could send a fake credential.
    pub(crate) fn take_unrecorded(&mut self) -> String {
        self.clear_after_submit()
    }

    fn clear_after_submit(&mut self) -> String {
        let text = self.canonical_text();
        self.clear_edit_history();
        self.buffer.clear();
        self.pending_pastes.clear();
        self.file_references.clear();
        self.cursor = 0;
        self.history_index = None;
        self.stash = None;
        text
    }

    /// While browsing history, strip a leading mode marker from the restored
    /// entry without detaching from the history stack. Returns whether it did.
    pub fn strip_browsed_prefix(&mut self, prefix: &str) -> bool {
        if self.history_index.is_none() {
            return false;
        }
        let Some(rest) = self.buffer.strip_prefix(prefix) else {
            return false;
        };
        self.buffer = rest.to_string();
        self.cursor = grapheme_count(&self.buffer);
        true
    }

    fn history_prev(&mut self) {
        if self.history.is_empty() {
            return;
        }
        let idx = match self.history_index {
            None => {
                self.stash = Some(self.buffer.clone());
                self.history.len() - 1
            }
            Some(0) => 0,
            Some(i) => i - 1,
        };
        self.history_index = Some(idx);
        self.set_buffer(self.history[idx].clone());
    }

    fn history_next(&mut self) {
        let Some(idx) = self.history_index else {
            return;
        };
        if idx + 1 < self.history.len() {
            self.history_index = Some(idx + 1);
            self.set_buffer(self.history[idx + 1].clone());
        } else {
            // Past the newest entry: restore the live draft.
            self.history_index = None;
            let draft = self.stash.take().unwrap_or_default();
            self.set_buffer(draft);
        }
    }

    /// Once the user edits while browsing history, detach from the history entry.
    fn commit_history_browse(&mut self) {
        self.history_index = None;
        self.stash = None;
    }

    /// Start editing the live buffer.
    /// Group one host input action's mutations into a single undo step.
    /// Opening an empty group does not change either history stack.
    pub fn begin_edit_group(&mut self) {
        if self.edit_group_depth == 0 {
            self.edit_group_recorded = false;
        }
        self.edit_group_depth += 1;
    }

    pub fn end_edit_group(&mut self) {
        self.edit_group_depth = self.edit_group_depth.saturating_sub(1);
        if self.edit_group_depth == 0 {
            self.edit_group_recorded = false;
        }
    }

    fn begin_edit(&mut self) {
        self.commit_history_browse();
        if self.edit_group_depth > 0 && self.edit_group_recorded {
            return;
        }
        self.edit_group_recorded = self.edit_group_depth > 0;
        let snapshot = self.edit_snapshot();
        push_edit_snapshot(&mut self.undo, snapshot);
        self.redo.clear();
    }

    fn edit_snapshot(&self) -> EditSnapshot {
        EditSnapshot {
            buffer: self.buffer.clone(),
            cursor: self.cursor,
            pastes: self.pending_pastes.clone(),
            files: self.file_references.clone(),
            attachments: self.edit_attachments.clone(),
        }
    }

    fn restore_edit(&mut self, snapshot: EditSnapshot) {
        self.commit_history_browse();
        self.buffer = snapshot.buffer;
        self.cursor = snapshot.cursor;
        self.pending_pastes = snapshot.pastes;
        self.file_references = snapshot.files;
        self.edit_attachments = snapshot.attachments;
        self.restored_attachments = Some(self.edit_attachments.clone());
    }

    pub fn can_undo(&self) -> bool {
        self.undo.iter().any(|snapshot| {
            snapshot.buffer != self.buffer
                || snapshot.pastes != self.pending_pastes
                || snapshot.files != self.file_references
                || snapshot.attachments != self.edit_attachments
        })
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    pub fn undo(&mut self) -> bool {
        while let Some(snapshot) = self.undo.pop() {
            if snapshot.buffer == self.buffer
                && snapshot.pastes == self.pending_pastes
                && snapshot.files == self.file_references
                && snapshot.attachments == self.edit_attachments
            {
                continue;
            }
            let current = self.edit_snapshot();
            push_edit_snapshot(&mut self.redo, current);
            self.restore_edit(snapshot);
            return true;
        }
        false
    }

    pub fn redo(&mut self) -> bool {
        let Some(snapshot) = self.redo.pop() else {
            return false;
        };
        let current = self.edit_snapshot();
        push_edit_snapshot(&mut self.undo, current);
        self.restore_edit(snapshot);
        true
    }

    /// Supply the host-owned attachment binding before editing or undo/redo.
    pub fn set_edit_attachments(&mut self, attachments: &[AttachmentRef]) {
        self.edit_attachments = attachments.to_vec();
        self.restored_attachments = None;
    }

    /// A history restoration carries its original binding back to the host.
    pub fn take_restored_attachments(&mut self) -> Option<Vec<AttachmentRef>> {
        self.restored_attachments.take()
    }

    /// Submission and session boundaries end the current draft's edit history.
    pub fn clear_edit_history(&mut self) {
        self.undo.clear();
        self.redo.clear();
        self.edit_group_recorded = false;
        self.killed.clear();
        self.restored_attachments = None;
    }

    fn remember_kill(&mut self, from: usize, to: usize) {
        if from == to {
            return;
        }
        let mut killed = self.buffer[from..to].to_string();
        for paste in &self.pending_pastes {
            killed = killed.replacen(&paste.placeholder, &paste.content, 1);
        }
        for file in &self.file_references {
            killed = killed.replacen(&file.placeholder, &file.content, 1);
        }
        // Images belong to the host, so yank must never create an orphan token.
        for (range, _) in scan_image_tokens(&killed, &self.image_token)
            .into_iter()
            .rev()
        {
            killed.replace_range(range, "");
        }
        self.killed = killed;
    }

    pub fn yank(&mut self) {
        if !self.killed.is_empty() {
            let text = self.killed.clone();
            self.insert_paste(&text);
        }
    }

    fn set_buffer(&mut self, s: String) {
        self.clear_edit_history();
        let s = normalize_input_text(&s);
        self.cursor = grapheme_count(&s);
        self.buffer = s;
    }

    /// Seed history (e.g. from a persisted store).
    pub fn set_history(&mut self, history: Vec<String>) {
        self.history = history;
    }

    /// The submission history, oldest first (for persistence).
    pub fn history(&self) -> &[String] {
        &self.history
    }

    /// Replace the buffer wholesale, placing the cursor at the end (used by
    /// autocompletion). Does not touch history.
    pub fn replace(&mut self, text: impl Into<String>) {
        let text = text.into();
        if text == self.buffer && self.pending_pastes.is_empty() && self.file_references.is_empty()
        {
            self.cursor = grapheme_count(&self.buffer);
            return;
        }
        self.begin_edit();
        self.pending_pastes.clear();
        self.file_references.clear();
        self.buffer = text;
        self.cursor = grapheme_count(&self.buffer);
    }

    // ---- image tokens -------------------------------------------------------

    /// Set how an attached image is written into the sentence. The session's
    /// language decides this, so it is set once the locale is known.
    pub fn set_image_token_template(&mut self, template: &str) {
        self.image_token = template.to_string();
    }

    pub fn set_file_token_template(&mut self, template: &str) {
        self.file_token = template.to_string();
    }

    /// How many images the sentence names.
    pub fn image_token_count(&self) -> usize {
        scan_image_tokens(&self.buffer, &self.image_token).len()
    }

    /// Byte spans and numbers of the tokens, in buffer order.
    pub(crate) fn image_token_spans(&self) -> Vec<(std::ops::Range<usize>, usize)> {
        scan_image_tokens(&self.buffer, &self.image_token)
    }

    /// Write an image into the sentence at the cursor, and answer where it
    /// belongs among the staged images: its position among the tokens. An
    /// image pasted ahead of another one IS the earlier image.
    pub fn insert_image_token(&mut self) -> usize {
        self.begin_edit();
        let at = byte_of_grapheme(&self.buffer, self.cursor);
        let index = self
            .image_token_spans()
            .iter()
            .filter(|(range, _)| range.end <= at)
            .count();
        let token = self.image_token.replace("{}", &(index + 1).to_string());
        self.buffer.insert_str(at, &format!("{token} "));
        self.cursor = grapheme_index_of(&self.buffer, at + token.len() + 1);
        self.renumber_image_tokens();
        index
    }

    /// Take a trailing `/image <path>` or `/attach <path>` command when the
    /// only text before it is already-inserted image tokens.
    ///
    /// The first attach inserts its token at the cursor. A person who then
    /// types `/image <path>` again has a buffer that no longer starts with
    /// `/`, so the ordinary slash parse would send the command text to the
    /// model and lose the second picture. The tokens are not prose: removing
    /// just the command keeps what the person already attached.
    pub fn take_trailing_attach_command(&mut self) -> Option<String> {
        let text = self.buffer.clone();
        for marker in ["/image ", "/attach "] {
            let Some(pos) = text.rfind(marker) else {
                continue;
            };
            let rest = text[pos + marker.len()..].trim();
            if rest.is_empty() || rest.contains('\n') {
                continue;
            }
            let mut words = rest.split_whitespace();
            let Some(path) = words.next() else {
                continue;
            };
            if words.next().is_some() {
                continue;
            }
            // Everything before the command must be image tokens (and the
            // whitespace between them). Prose before it is a message.
            let prefix = &text[..pos];
            let mut masked = prefix.to_string();
            for (range, _) in scan_image_tokens(prefix, &self.image_token)
                .into_iter()
                .rev()
            {
                masked.replace_range(range, "");
            }
            if !masked.trim().is_empty() {
                continue;
            }
            let mut kept = prefix.to_string();
            while kept.ends_with('\n') {
                kept.pop();
            }
            if !kept.is_empty() && !kept.ends_with(' ') {
                kept.push(' ');
            }
            self.rewrite(kept, usize::MAX);
            return Some(path.to_string());
        }
        None
    }

    /// Remove the `ordinal`-th token (1-based) and the space it brought with
    /// it, then renumber what is left.
    pub fn remove_image_token(&mut self, ordinal: usize) {
        let Some((range, _)) = self
            .image_token_spans()
            .get(ordinal.wrapping_sub(1))
            .cloned()
        else {
            return;
        };
        self.begin_edit();
        let mut end = range.end;
        if self.buffer[end..].starts_with(' ') {
            end += 1;
        }
        let cursor_byte = byte_of_grapheme(&self.buffer, self.cursor);
        let mut text = self.buffer.clone();
        text.replace_range(range.start..end, "");
        let moved = if cursor_byte <= range.start {
            cursor_byte
        } else if cursor_byte >= end {
            cursor_byte - (end - range.start)
        } else {
            range.start
        };
        self.rewrite(text, moved);
        self.renumber_image_tokens();
    }

    /// Enforce the one invariant, whatever an edit did to the text: the k-th
    /// token names the k-th staged image. Answers with the index each
    /// surviving token names *now*, in order, so the caller can rebuild its
    /// list — it never rebuilds an attachment from the text, only reorders
    /// the ones it already holds.
    ///
    /// A token an edit broke is gone, a token naming an image that is not
    /// staged is gone, and a token the user copied is one image referred to
    /// once. Called after every edit, so what the user reads and what the
    /// model receives cannot drift apart.
    pub fn reconcile_image_tokens(&mut self, staged: usize) -> Vec<usize> {
        let mut keep = Vec::new();
        let mut seen = Vec::new();
        let mut drop: Vec<std::ops::Range<usize>> = Vec::new();
        for (range, number) in self.image_token_spans() {
            let index = number.wrapping_sub(1);
            if number == 0 || number > staged || seen.contains(&index) {
                drop.push(range);
            } else {
                seen.push(index);
                keep.push(index);
            }
        }
        for range in drop.into_iter().rev() {
            let mut end = range.end;
            if self.buffer[end..].starts_with(' ') {
                end += 1;
            }
            let cursor_byte = byte_of_grapheme(&self.buffer, self.cursor);
            let mut text = self.buffer.clone();
            text.replace_range(range.start..end, "");
            let moved = if cursor_byte <= range.start {
                cursor_byte
            } else if cursor_byte >= end {
                cursor_byte - (end - range.start)
            } else {
                range.start
            };
            self.rewrite(text, moved);
        }
        self.renumber_image_tokens();
        keep
    }

    /// Rewrite every token's number to its position, keeping the cursor where
    /// the user left it — the numbers can change width (9 → 10), and a cursor
    /// that ended up inside a token is put just after it.
    fn renumber_image_tokens(&mut self) {
        let tokens = self.image_token_spans();
        if tokens.is_empty() {
            return;
        }
        let cursor_byte = byte_of_grapheme(&self.buffer, self.cursor);
        let mut out = String::with_capacity(self.buffer.len());
        let mut moved = None;
        let mut last = 0usize;
        for (position, (range, _)) in tokens.iter().enumerate() {
            if moved.is_none() && cursor_byte <= range.start {
                moved = Some(out.len() + (cursor_byte - last));
            }
            out.push_str(&self.buffer[last..range.start]);
            out.push_str(&self.image_token.replace("{}", &(position + 1).to_string()));
            if moved.is_none() && cursor_byte < range.end {
                moved = Some(out.len());
            }
            last = range.end;
        }
        let tail = out.len();
        out.push_str(&self.buffer[last..]);
        // `unwrap_or` evaluates its argument either way, and past the last
        // token `cursor_byte - last` is the only form that is not a subtraction
        // waiting to underflow.
        let moved = moved
            .unwrap_or_else(|| tail + cursor_byte.saturating_sub(last))
            .min(out.len());
        self.rewrite(out, moved);
    }

    /// Replace the buffer and place the cursor at a byte offset within it.
    /// The offset is resolved through [`grapheme_index_of`], so an edit that
    /// merged the text around the cursor still leaves it on a boundary.
    fn rewrite(&mut self, text: String, cursor_byte: usize) {
        self.cursor = grapheme_index_of(&text, cursor_byte);
        self.buffer = text;
    }

    /// Move every token's number up by `by`, to make room for images that are
    /// being put back ahead of this draft. Without it a restored message and
    /// the draft written since would both start at `#1`, and one set of names
    /// would read as a copy of the other.
    pub fn shift_image_token_numbers(&mut self, by: usize) {
        if by == 0 {
            return;
        }
        let tokens = self.image_token_spans();
        let mut out = String::with_capacity(self.buffer.len());
        let mut last = 0usize;
        for (range, number) in &tokens {
            out.push_str(&self.buffer[last..range.start]);
            out.push_str(&self.image_token.replace("{}", &(number + by).to_string()));
            last = range.end;
        }
        out.push_str(&self.buffer[last..]);
        let cursor = self.cursor.min(grapheme_count(&out));
        self.buffer = out;
        self.cursor = cursor;
    }

    /// The token the cursor is strictly inside — not at either edge, which is
    /// where a caret may rest.
    fn token_interior(&self) -> Option<std::ops::Range<usize>> {
        let at = byte_of_grapheme(&self.buffer, self.cursor);
        self.editable_token_ranges()
            .into_iter()
            .find(|range| at > range.start && at < range.end)
    }

    /// The token the cursor is inside or at the far edge of, as a byte span.
    /// `before` looks at what a backward step would cross, otherwise forward.
    fn token_across(&self, before: bool) -> Option<std::ops::Range<usize>> {
        let at = byte_of_grapheme(&self.buffer, self.cursor);
        self.editable_token_ranges().into_iter().find_map(|range| {
            let crosses = if before {
                at > range.start && at <= range.end
            } else {
                at >= range.start && at < range.end
            };
            crosses.then_some(range)
        })
    }

    fn editable_token_ranges(&self) -> Vec<std::ops::Range<usize>> {
        let mut ranges: Vec<_> = self
            .image_token_spans()
            .into_iter()
            .map(|(range, _)| range)
            .collect();
        for reference in &self.file_references {
            if let Some(start) = self.buffer.find(&reference.placeholder) {
                ranges.push(start..start + reference.placeholder.len());
            }
        }
        ranges.sort_by_key(|range| range.start);
        ranges
    }
}

#[cfg(test)]
mod history_tests {
    use super::*;

    #[test]
    fn take_records_history_and_skips_empty_and_dupes() {
        let mut c = Composer::new();
        c.replace("修复登录问题");
        assert_eq!(c.take(), "修复登录问题");
        c.replace("增加测试");
        assert_eq!(c.take(), "增加测试");
        c.replace("增加测试");
        let _ = c.take(); // consecutive duplicate skipped
        c.replace("   ");
        let _ = c.take(); // whitespace-only skipped
        assert_eq!(
            c.history(),
            &["修复登录问题".to_string(), "增加测试".to_string()]
        );
    }

    #[test]
    fn up_from_empty_recalls_last_submission() {
        let mut c = Composer::new();
        c.set_history(vec!["修复登录问题".into(), "增加测试".into()]);
        assert!(c.is_empty());
        c.up();
        assert_eq!(c.text(), "增加测试");
        assert!(c.is_browsing_history());
        c.up();
        assert_eq!(c.text(), "修复登录问题");
        // Cursor at end.
        assert_eq!(c.cursor(), grapheme_count("修复登录问题"));
    }

    #[test]
    fn down_restores_draft_after_history_browse() {
        let mut c = Composer::new();
        c.set_history(vec!["修复登录问题".into(), "增加测试".into()]);
        c.replace("修复");
        c.up();
        assert_eq!(c.text(), "增加测试");
        c.up();
        assert_eq!(c.text(), "修复登录问题");
        c.down();
        assert_eq!(c.text(), "增加测试");
        c.down();
        assert_eq!(c.text(), "修复");
        assert!(!c.is_browsing_history());
    }

    #[test]
    fn empty_draft_restores_to_empty_after_browse() {
        let mut c = Composer::new();
        c.set_history(vec!["hello".into()]);
        c.up();
        assert_eq!(c.text(), "hello");
        c.down();
        assert!(c.is_empty());
    }

    #[test]
    fn multiline_history_entry_up_on_first_line_goes_older() {
        let mut c = Composer::new();
        c.set_history(vec!["older".into(), "line1\nline2".into()]);
        c.up();
        assert_eq!(c.text(), "line1\nline2");
        // Cursor is at end (last line). Move to first line then Up → older.
        c.move_to_line_start();
        // end is last line; go home of last line then up
        while c.cursor_row_col_display().0 > 0 {
            c.move_vertical(-1);
        }
        assert_eq!(c.cursor_row_col_display().0, 0);
        c.up();
        assert_eq!(c.text(), "older");
    }

    #[test]
    fn slash_commands_are_recorded_like_normal_tasks() {
        let mut c = Composer::new();
        c.replace("/model deepseek");
        let _ = c.take();
        c.replace("/btw 为什么这样设计");
        let _ = c.take();
        assert_eq!(
            c.history(),
            &[
                "/model deepseek".to_string(),
                "/btw 为什么这样设计".to_string()
            ]
        );
    }

    // ---- grapheme-cursor invariant (the editor's correctness contract) ------

    /// Type each character as its OWN key event.
    ///
    /// This is how a terminal without the Kitty keyboard protocol delivers a
    /// combining mark: the base arrives, then the mark arrives as its own
    /// event. One event is not one grapheme, which is exactly the assumption
    /// the cursor arithmetic used to make.
    fn type_each(c: &mut Composer, s: &str) {
        for ch in s.chars() {
            c.apply_editing_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::empty()));
        }
    }

    /// The invariant every mutation has to leave behind: the cursor is a real
    /// grapheme boundary, so it is inside `[0, grapheme_count]` and the byte it
    /// names is the START of the grapheme it is numbered after.
    fn assert_cursor_on_boundary(c: &Composer) {
        let text = c.text();
        let count = grapheme_count(text);
        assert!(
            c.cursor() <= count,
            "cursor {} is past the {count} graphemes of {text:?}",
            c.cursor()
        );
        let byte = byte_of_grapheme(text, c.cursor());
        assert_eq!(
            grapheme_index_of(text, byte),
            c.cursor(),
            "cursor {} is not on a grapheme boundary in {text:?}",
            c.cursor()
        );
    }

    #[test]
    fn plain_latin_edits_one_character_at_a_time() {
        let mut c = Composer::new();
        type_each(&mut c, "abc");
        assert_eq!(c.cursor(), 3);
        c.backspace();
        assert_eq!(c.text(), "ab");
        c.move_left();
        c.delete();
        assert_eq!(c.text(), "a");
        assert_eq!(c.cursor(), 1);
        assert_cursor_on_boundary(&c);
    }

    #[test]
    fn a_hanzi_backspaces_as_one_character() {
        let mut c = Composer::new();
        type_each(&mut c, "中文输入");
        assert_cursor_on_boundary(&c);
        assert_eq!(c.cursor(), 4);
        c.backspace();
        assert_eq!(c.text(), "中文输");
        c.backspace();
        assert_eq!(c.text(), "中文");
        assert_eq!(c.cursor(), 2);
    }

    #[test]
    fn a_lone_combining_mark_does_not_move_the_cursor_off_the_cluster() {
        let mut c = Composer::new();
        type_each(&mut c, "e");
        assert_eq!(c.cursor(), 1);
        // The mark alone is one grapheme to the segmenter; with the `e` it is
        // one grapheme of text. The cursor must count the text, not the keys.
        type_each(&mut c, "\u{301}");
        assert_eq!(c.text(), "e\u{301}");
        assert_eq!(grapheme_count(c.text()), 1);
        assert_eq!(c.cursor(), 1);
        assert_cursor_on_boundary(&c);
        // Which is what makes the next edit land on real text.
        c.backspace();
        assert_eq!(c.text(), "");
        assert_eq!(c.cursor(), 0);
    }

    #[test]
    fn a_combining_cluster_moves_and_deletes_as_one_grapheme() {
        let mut c = Composer::new();
        type_each(&mut c, "e\u{301}x");
        assert_eq!(grapheme_count(c.text()), 2);
        assert_eq!(c.cursor(), 2);
        assert_cursor_on_boundary(&c);
        c.move_left();
        assert_eq!(c.cursor(), 1, "one step crosses the whole cluster");
        c.move_left();
        assert_eq!(c.cursor(), 0);
        c.move_right();
        assert_eq!(c.cursor(), 1);
        c.move_to_line_end();
        assert_eq!(c.cursor(), 2);
        c.backspace();
        assert_eq!(c.text(), "e\u{301}");
        assert_eq!(c.cursor(), 1);
        c.move_to_line_start();
        c.delete();
        assert_eq!(c.text(), "");
    }

    #[test]
    fn an_emoji_modifier_edits_as_one_grapheme() {
        let mut c = Composer::new();
        type_each(&mut c, "\u{1f44d}\u{1f3fd}");
        assert_eq!(grapheme_count(c.text()), 1);
        assert_eq!(c.cursor(), 1);
        assert_cursor_on_boundary(&c);
        c.backspace();
        assert_eq!(c.text(), "");
    }

    #[test]
    fn a_zwj_sequence_edits_as_one_grapheme() {
        let mut c = Composer::new();
        type_each(
            &mut c,
            "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}\u{200d}\u{1f466}",
        );
        assert_eq!(grapheme_count(c.text()), 1, "the family is one grapheme");
        assert_eq!(c.cursor(), 1);
        assert_cursor_on_boundary(&c);
        c.backspace();
        assert_eq!(c.text(), "");
    }

    #[test]
    fn a_variation_selector_edits_as_one_grapheme() {
        let mut c = Composer::new();
        type_each(&mut c, "\u{2764}\u{fe0f}");
        assert_eq!(grapheme_count(c.text()), 1);
        assert_eq!(c.cursor(), 1);
        assert_cursor_on_boundary(&c);
        c.backspace();
        assert_eq!(c.text(), "");
    }

    #[test]
    fn a_regional_indicator_pair_edits_as_one_grapheme() {
        let mut c = Composer::new();
        type_each(&mut c, "\u{1f1e8}\u{1f1f3}");
        assert_eq!(grapheme_count(c.text()), 1, "the flag is one grapheme");
        assert_eq!(c.cursor(), 1);
        assert_cursor_on_boundary(&c);
        c.backspace();
        assert_eq!(c.text(), "");
    }

    #[test]
    fn no_edit_leaves_the_cursor_inside_a_grapheme() {
        let mut c = Composer::new();
        for chunk in [
            "修",
            "复",
            "e",
            "\u{301}",
            "\u{1f44d}",
            "\u{1f3fd}",
            "\u{1f468}\u{200d}\u{1f469}",
            "x",
            "\n",
            "中",
            "\u{1f1e8}\u{1f1f3}",
        ] {
            type_each(&mut c, chunk);
            assert_cursor_on_boundary(&c);
        }
        // Walk back over every position, then delete forward over every one.
        c.move_to_line_end();
        for _ in 0..24 {
            c.backspace();
            assert_cursor_on_boundary(&c);
        }
        assert_eq!(c.text(), "");
        c.move_to_line_start();
        for _ in 0..4 {
            c.delete();
            assert_cursor_on_boundary(&c);
        }
    }

    #[test]
    fn inserted_tokens_leave_the_cursor_on_a_boundary() {
        let mut c = Composer::new();
        type_each(&mut c, "e\u{301}");
        // A token written next to a cluster that a mark joined.
        c.insert_image_token();
        assert_cursor_on_boundary(&c);
        assert_eq!(c.text(), "e\u{301}[image #1] ");
        c.insert_file_reference("/tmp/notes.txt", "notes.txt");
        assert_cursor_on_boundary(&c);
        c.insert_paste("line1\nline2\nline3\nline4\nline5");
        assert_cursor_on_boundary(&c);
        // Editing back through the chip, the reference, the token and the
        // cluster still holds — a token comes out as one step, a grapheme as
        // one step, and the cursor stays on a boundary after each.
        for _ in 0..40 {
            if c.text().is_empty() {
                break;
            }
            c.backspace();
            assert_cursor_on_boundary(&c);
        }
        assert_eq!(c.text(), "", "every grapheme and every token can come out");
    }

    #[test]
    fn paste_keeps_a_multiline_emoji_payload_intact() {
        // The Windows Alt+V path reads the OS clipboard as Unicode and feeds
        // this same insertion path. Newlines stay buffer newlines and the
        // non-BMP payload is not narrowed or split.
        let mut c = Composer::new();
        c.insert_paste("第一行 😀\n第二行 👨‍👩‍👧‍👦");
        assert_eq!(c.text(), "第一行 😀\n第二行 👨‍👩‍👧‍👦");
        assert_eq!(c.cursor(), c.len());
    }

    /// The composer buffer is painted as terminal cells verbatim, so it must
    /// never hold a tab or a control character: the terminal would expand or
    /// interpret it while the renderer counted one column, and everything
    /// painted after it on the row lands in the wrong cell.
    #[test]
    fn paste_and_history_are_cell_safe_before_they_are_painted() {
        let mut c = Composer::new();
        c.insert_str("a\tb");
        assert_eq!(
            c.text(),
            "a       b",
            "a tab expands to the next 8-col stop"
        );
        c.insert_str("x\u{1b}[31my");
        assert_eq!(c.text(), "a       bx [31my");
        assert!(!c.text().chars().any(|ch| ch != '\n' && ch.is_control()));

        let mut c = Composer::new();
        c.insert_paste("l1\n\tl2");
        assert_eq!(c.text(), "l1\n        l2");

        // A large paste collapses to a chip but keeps its content for
        // submission; the stored copy is painted again by yank or history, so
        // it goes through the same gate.
        let big = "\tline\n".repeat(600) + "\u{1b}";
        let mut c = Composer::new();
        c.insert_paste(&big);
        assert_eq!(c.pending_pastes.len(), 1);
        assert!(
            !c.pending_pastes[0]
                .content
                .chars()
                .any(|ch| ch != '\n' && ch.is_control()),
            "{:?}",
            &c.pending_pastes[0].content[..40.min(c.pending_pastes[0].content.len())]
        );

        // History seeded from a persisted store can predate this gate.
        let mut c = Composer::new();
        c.set_history(vec!["old\tcommand\u{1b}".to_string()]);
        c.history_prev();
        assert!(
            !c.text().chars().any(|ch| ch != '\n' && ch.is_control()),
            "{:?}",
            c.text()
        );
    }

    /// ↑ shows a history line. Quit must keep the unsent draft, including a
    /// paste that the editor is showing as a chip. Enter still submits the
    /// visible history line.
    #[test]
    fn history_browse_persists_the_stashed_draft_not_the_visible_line() {
        let mut c = Composer::new();
        c.set_history(vec!["older".into(), "newer".into()]);
        let pasted = "one\ntwo\nthree\nfour\nfive";
        c.insert_paste(pasted);
        c.insert_str(" tail");
        c.history_prev();
        assert_eq!(c.text(), "newer");
        assert_eq!(c.canonical_text(), "newer");
        assert_eq!(c.persisted_text(), format!("{pasted} tail"));
    }

    #[test]
    fn a_wrapped_field_maps_the_caret_of_a_cluster() {
        let mut c = Composer::new();
        type_each(&mut c, "e\u{301}");
        // One grapheme is one display column, so the caret is after it.
        assert_eq!(c.cursor_row_col_display(), (0, 1));
        assert_eq!(c.text_before_cursor(), "e\u{301}");
    }
}

#[cfg(test)]
mod edit_history_tests {
    use super::*;
    fn undo(c: &mut Composer) -> bool {
        let before = c.text().to_string();
        c.apply_editing_key(KeyEvent::new(KeyCode::Char('z'), KeyModifiers::CONTROL));
        before != c.text()
    }
    fn redo(c: &mut Composer) -> bool {
        let before = c.text().to_string();
        c.apply_editing_key(KeyEvent::new(
            KeyCode::Char('z'),
            KeyModifiers::CONTROL | KeyModifiers::SHIFT,
        ));
        before != c.text()
    }

    #[test]
    fn noop_deletions_and_empty_insert_preserve_redo() {
        let mut c = Composer::new();
        c.insert_str("中文");
        assert!(c.undo());
        c.backspace();
        c.delete();
        c.kill_to_line_start();
        c.kill_to_line_end();
        c.delete_word_back();
        c.insert_str("");
        assert!(c.redo());
        assert_eq!(c.text(), "中文");
        c.insert_str("新");
        assert!(c.undo());
        c.move_to_line_start();
        c.backspace();
        c.kill_to_line_start();
        assert!(c.redo());
        assert_eq!(c.text(), "中文新");
        assert!(c.undo());
        c.move_to_line_end();
        c.delete();
        c.kill_to_line_end();
        assert!(c.redo());
        assert_eq!(c.text(), "中文新");
    }
    #[test]
    fn edit_group_restores_entire_mixed_file_paste_in_one_step() {
        let mut c = Composer::new();
        c.insert_str("原草稿");
        c.begin_edit_group();
        c.insert_str(" 前 ");
        c.insert_file_reference("/tmp/文件", "文件");
        c.insert_str(" 后");
        c.end_edit_group();
        let text = c.canonical_text();
        assert!(c.undo());
        assert_eq!(c.text(), "原草稿");
        assert!(c.redo());
        assert_eq!(c.canonical_text(), text);
        assert!(c.undo());
        c.begin_edit_group();
        c.insert_str("");
        c.end_edit_group();
        assert!(c.redo());
    }
    #[test]
    fn editing_history_restores_image_bindings_with_tokens() {
        use leveler_client_protocol::{AttachmentId, AttachmentKind};
        let image = AttachmentRef {
            id: AttachmentId::new("image-a"),
            kind: AttachmentKind::Image,
            name: "a.png".into(),
            mime_type: "image/png".into(),
            size_bytes: 1,
            sha256: "hash".into(),
            width: Some(1),
            height: Some(1),
            source_path: None,
            preview_path: None,
        };
        let mut c = Composer::new();
        c.set_edit_attachments(&[]);
        c.insert_image_token();
        c.set_edit_attachments(std::slice::from_ref(&image));
        c.move_left();
        c.backspace();
        c.set_edit_attachments(&[]);
        assert!(c.undo());
        assert_eq!(c.image_token_count(), 1);
        assert_eq!(c.take_restored_attachments(), Some(vec![image]));
        assert!(c.redo());
        assert_eq!(c.image_token_count(), 0);
        assert_eq!(c.take_restored_attachments(), Some(vec![]));
    }
    #[test]
    fn editing_history_is_bounded_and_yank_restores_canonical_payload() {
        let mut c = Composer::new();
        for _ in 0..150 {
            c.insert_char('中');
        }
        assert!(c.undo.len() <= EDIT_HISTORY_LIMIT);
        let paste = "内容\n".repeat(8);
        c.replace("");
        c.insert_paste(&paste);
        c.kill_to_line_start();
        c.yank();
        assert_eq!(c.canonical_text(), paste);
        c.replace("");
        c.insert_file_reference("/tmp/真实路径", "路径");
        c.kill_to_line_start();
        c.yank();
        assert_eq!(c.canonical_text(), "/tmp/真实路径");
    }
    #[test]
    fn editing_history_restores_graphemes_and_invalidates_redo() {
        let mut c = Composer::new();
        c.insert_str("中文👩‍💻");
        c.backspace();
        assert!(undo(&mut c));
        assert_eq!(c.text(), "中文👩‍💻");
        assert!(redo(&mut c));
        assert_eq!(c.text(), "中文");
        assert!(undo(&mut c));
        c.insert_str("新");
        assert!(!redo(&mut c));
    }
    #[test]
    fn editing_history_preserves_paste_and_file_payloads() {
        let mut c = Composer::new();
        let paste = "长内容\n".repeat(8);
        c.insert_paste(&paste);
        assert!(undo(&mut c));
        assert!(c.is_empty());
        assert!(redo(&mut c));
        assert_eq!(c.canonical_text(), paste);
        c.insert_file_reference("/tmp/中文.txt", "中文.txt");
        let text = c.canonical_text();
        assert!(undo(&mut c));
        assert_eq!(c.canonical_text(), paste);
        assert!(redo(&mut c));
        assert_eq!(c.canonical_text(), text);
    }
    #[test]
    fn editing_history_kill_yank_and_submission_boundary() {
        let mut c = Composer::new();
        c.insert_str("第一行\n第二行");
        c.kill_to_line_start();
        assert_eq!(c.text(), "第一行\n");
        assert!(undo(&mut c));
        assert_eq!(c.text(), "第一行\n第二行");
        c.kill_to_line_start();
        c.apply_editing_key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL));
        assert_eq!(c.text(), "第一行\n第二行");
        c.take();
        assert!(!undo(&mut c));
        c.apply_editing_key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL));
        assert!(c.is_empty());
    }
    #[test]
    fn editing_history_detaches_browse_and_restores_edited_entry() {
        let mut c = Composer::new();
        c.set_history(vec!["旧输入".into()]);
        c.insert_str("草稿");
        c.history_prev();
        c.insert_str("编辑");
        assert!(!c.is_browsing_history());
        assert!(undo(&mut c));
        assert_eq!(c.text(), "旧输入");
        assert!(!c.is_browsing_history());
    }
}
