//! Terminal takeover for an interactive `!command`.
//!
//! While an interactive user shell runs, the workbench is suspended and the
//! person's keyboard belongs to the child. Crossterm has already parsed the
//! terminal's bytes into key events, so this module is the inverse: the exact
//! byte sequence a terminal would have sent for that key. Only keys a
//! full-screen program needs are encoded; unknown keys send nothing rather
//! than inventing input.

use std::io::{self, Stdout, Write};

use crossterm::event::{
    DisableMouseCapture, EnableMouseCapture, KeyCode, KeyEvent, KeyEventKind, KeyModifiers,
};
use crossterm::terminal::{DisableLineWrap, EnableLineWrap, LeaveAlternateScreen};
use crossterm::{cursor, execute};

/// Leave the workbench for an attached PTY.
///
/// Raw mode deliberately stays ON. The child is a remote PTY, so this process
/// is the terminal proxy: cooked mode would echo keystrokes locally, buffer
/// them until Enter, and turn Ctrl+C into a signal to the TUI instead of the
/// byte 0x03 the child expects. Only the alternate screen, our mouse capture
/// and our line-wrap override are undone.
pub(crate) fn suspend_workbench(stdout: &mut Stdout) -> io::Result<()> {
    execute!(
        stdout,
        LeaveAlternateScreen,
        DisableMouseCapture,
        EnableLineWrap,
        cursor::Show
    )?;
    stdout.flush()
}

/// Take the workbench back after the attached execution ended.
pub(crate) fn resume_workbench(stdout: &mut Stdout) -> io::Result<()> {
    execute!(stdout, EnableMouseCapture, DisableLineWrap)?;
    stdout.flush()
}

/// Encode one key press as the bytes a terminal would deliver.
///
/// Release records (Windows) carry no input and produce nothing. Alt+char is
/// sent as ESC followed by the character; modifier combinations on cursor and
/// function keys use the xterm `CSI 1;<mod>` form.
pub(crate) fn key_bytes(key: &KeyEvent) -> Vec<u8> {
    if key.kind == KeyEventKind::Release {
        return Vec::new();
    }
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    let shift = key.modifiers.contains(KeyModifiers::SHIFT);
    let modifier = 1 + u8::from(shift) + 2 * u8::from(alt) + 4 * u8::from(ctrl);
    let mut out = Vec::new();
    match key.code {
        KeyCode::Char(c) => {
            if ctrl {
                if let Some(byte) = control_byte(c) {
                    if alt {
                        out.push(0x1b);
                    }
                    out.push(byte);
                } else {
                    if alt {
                        out.push(0x1b);
                    }
                    out.extend(c.to_string().as_bytes());
                }
            } else {
                if alt {
                    out.push(0x1b);
                }
                out.extend(c.to_string().as_bytes());
            }
        }
        KeyCode::Enter => out.push(b'\r'),
        KeyCode::Tab => out.push(b'\t'),
        KeyCode::BackTab => out.extend_from_slice(b"\x1b[Z"),
        KeyCode::Backspace => out.push(0x7f),
        KeyCode::Esc => out.push(0x1b),
        KeyCode::Null => out.push(0x00),
        KeyCode::Up => csi_letter(&mut out, b'A', modifier),
        KeyCode::Down => csi_letter(&mut out, b'B', modifier),
        KeyCode::Right => csi_letter(&mut out, b'C', modifier),
        KeyCode::Left => csi_letter(&mut out, b'D', modifier),
        KeyCode::Home => csi_letter(&mut out, b'H', modifier),
        KeyCode::End => csi_letter(&mut out, b'F', modifier),
        KeyCode::Insert => csi_tilde(&mut out, 2, modifier),
        KeyCode::Delete => csi_tilde(&mut out, 3, modifier),
        KeyCode::PageUp => csi_tilde(&mut out, 5, modifier),
        KeyCode::PageDown => csi_tilde(&mut out, 6, modifier),
        KeyCode::F(n) => function_key(&mut out, n, modifier),
        _ => {}
    }
    out
}

/// One paste payload. Bracketed-paste markers are deliberately not added: the
/// child may not have enabled bracketed paste, and unknown markers would
/// become literal input.
pub(crate) fn paste_bytes(text: &str) -> Vec<u8> {
    text.as_bytes().to_vec()
}

fn control_byte(c: char) -> Option<u8> {
    match c {
        'a'..='z' => Some(c as u8 - b'a' + 1),
        'A'..='Z' => Some(c as u8 - b'A' + 1),
        '@' => Some(0x00),
        '[' => Some(0x1b),
        '\\' => Some(0x1c),
        ']' => Some(0x1d),
        '^' => Some(0x1e),
        '_' => Some(0x1f),
        '?' => Some(0x7f),
        ' ' => Some(0x00),
        _ => None,
    }
}

fn csi_letter(out: &mut Vec<u8>, final_byte: u8, modifier: u8) {
    if modifier == 1 {
        out.extend_from_slice(&[0x1b, b'[', final_byte]);
    } else {
        out.extend_from_slice(format!("\x1b[1;{modifier}").as_bytes());
        out.push(final_byte);
    }
}

fn csi_tilde(out: &mut Vec<u8>, number: u8, modifier: u8) {
    if modifier == 1 {
        out.extend_from_slice(format!("\x1b[{number}~").as_bytes());
    } else {
        out.extend_from_slice(format!("\x1b[{number};{modifier}~").as_bytes());
    }
}

fn function_key(out: &mut Vec<u8>, n: u8, modifier: u8) {
    let (letter, tilde) = match n {
        1 => (Some(b'P'), None),
        2 => (Some(b'Q'), None),
        3 => (Some(b'R'), None),
        4 => (Some(b'S'), None),
        5 => (None, Some(15)),
        6 => (None, Some(17)),
        7 => (None, Some(18)),
        8 => (None, Some(19)),
        9 => (None, Some(20)),
        10 => (None, Some(21)),
        11 => (None, Some(23)),
        12 => (None, Some(24)),
        _ => (None, None),
    };
    if let Some(final_byte) = letter {
        if modifier == 1 {
            out.extend_from_slice(&[0x1b, b'O', final_byte]);
        } else {
            csi_letter(out, final_byte, modifier);
        }
    } else if let Some(number) = tilde {
        csi_tilde(out, number, modifier);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(code: KeyCode, modifiers: KeyModifiers) -> Vec<u8> {
        key_bytes(&KeyEvent::new(code, modifiers))
    }

    #[test]
    fn printable_and_unicode_input_is_utf8() {
        assert_eq!(key(KeyCode::Char('a'), KeyModifiers::NONE), b"a");
        assert_eq!(
            key(KeyCode::Char('你'), KeyModifiers::NONE),
            "你".as_bytes()
        );
        assert_eq!(key(KeyCode::Enter, KeyModifiers::NONE), b"\r");
        assert_eq!(key(KeyCode::Tab, KeyModifiers::NONE), b"\t");
        assert_eq!(key(KeyCode::Backspace, KeyModifiers::NONE), b"\x7f");
        assert_eq!(key(KeyCode::Esc, KeyModifiers::NONE), b"\x1b");
    }

    #[test]
    fn control_keys_keep_their_terminal_bytes() {
        assert_eq!(key(KeyCode::Char('c'), KeyModifiers::CONTROL), vec![0x03]);
        assert_eq!(key(KeyCode::Char('d'), KeyModifiers::CONTROL), vec![0x04]);
        assert_eq!(key(KeyCode::Char('z'), KeyModifiers::CONTROL), vec![0x1a]);
        assert_eq!(key(KeyCode::Char('@'), KeyModifiers::CONTROL), vec![0x00]);
        assert_eq!(key(KeyCode::Char('['), KeyModifiers::CONTROL), vec![0x1b]);
    }

    #[test]
    fn alt_is_an_escape_prefix() {
        assert_eq!(key(KeyCode::Char('x'), KeyModifiers::ALT), b"\x1bx");
        assert_eq!(
            key(
                KeyCode::Char('c'),
                KeyModifiers::CONTROL | KeyModifiers::ALT
            ),
            vec![0x1b, 0x03]
        );
    }

    #[test]
    fn cursor_and_editing_keys_use_xterm_sequences() {
        assert_eq!(key(KeyCode::Up, KeyModifiers::NONE), b"\x1b[A");
        assert_eq!(key(KeyCode::Left, KeyModifiers::NONE), b"\x1b[D");
        assert_eq!(key(KeyCode::Delete, KeyModifiers::NONE), b"\x1b[3~");
        assert_eq!(key(KeyCode::PageDown, KeyModifiers::NONE), b"\x1b[6~");
        assert_eq!(key(KeyCode::Home, KeyModifiers::NONE), b"\x1b[H");
        assert_eq!(key(KeyCode::BackTab, KeyModifiers::NONE), b"\x1b[Z");
        // Ctrl+Up, Shift+Up and Ctrl+Shift+Right in xterm's parameter form.
        assert_eq!(key(KeyCode::Up, KeyModifiers::CONTROL), b"\x1b[1;5A");
        assert_eq!(key(KeyCode::Up, KeyModifiers::SHIFT), b"\x1b[1;2A");
        assert_eq!(
            key(KeyCode::Right, KeyModifiers::CONTROL | KeyModifiers::SHIFT),
            b"\x1b[1;6C"
        );
    }

    #[test]
    fn function_keys_match_xterm() {
        assert_eq!(key(KeyCode::F(1), KeyModifiers::NONE), b"\x1bOP");
        assert_eq!(key(KeyCode::F(4), KeyModifiers::NONE), b"\x1bOS");
        assert_eq!(key(KeyCode::F(5), KeyModifiers::NONE), b"\x1b[15~");
        assert_eq!(key(KeyCode::F(12), KeyModifiers::NONE), b"\x1b[24~");
    }

    #[test]
    fn release_records_send_nothing() {
        let mut event = KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE);
        event.kind = KeyEventKind::Release;
        assert!(key_bytes(&event).is_empty());
    }

    #[test]
    fn paste_is_forwarded_verbatim() {
        assert_eq!(paste_bytes("a\nb 你好"), "a\nb 你好".as_bytes());
    }
}
