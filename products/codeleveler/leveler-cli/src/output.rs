//! Terminal output helpers. Rendering only — no business logic.

use console::style;

use leveler_app::doctor;
use leveler_client_protocol::{DiagnosticFinding, DiagnosticStatus};

/// A styled output line builder.
pub struct Line;

impl Line {
    pub fn heading(text: &str) -> String {
        style(text).bold().cyan().to_string()
    }
    pub fn ok(text: &str) -> String {
        format!("{} {}", style("✓").green().bold(), text)
    }
    pub fn warn(text: &str) -> String {
        format!("{} {}", style("!").yellow().bold(), text)
    }
    pub fn fail(text: &str) -> String {
        format!("{} {}", style("✗").red().bold(), text)
    }
}

/// Error banner prefix for the top-level handler.
pub fn error_prefix() -> String {
    style("error:").red().bold().to_string()
}

/// Exit status a Unix pipeline stage conventionally reports for a broken pipe:
/// dead from SIGPIPE, 128 + 13.
pub(crate) const BROKEN_PIPE_EXIT: u8 = 141;

/// Whether this error is a closed downstream reader rather than a real failure.
///
/// Rust ignores SIGPIPE, so a command whose reader stopped early (`… | head -1`)
/// gets `EPIPE` from `write`. That is the pipeline working as asked, not a bug
/// to report.
pub(crate) fn is_broken_pipe(error: &std::io::Error) -> bool {
    // Windows reports a closed pipe as ERROR_BROKEN_PIPE (109), not EPIPE.
    error.kind() == std::io::ErrorKind::BrokenPipe
        || (cfg!(windows) && error.raw_os_error() == Some(109))
}

/// Write `bytes` to stdout, ending the process cleanly when the reader is gone.
///
/// Callers that emit a whole payload (a completion script, a JSON document)
/// use this instead of `print!`, so a closed pipe terminates the process the way
/// a conventional filter does — no panic, no stderr noise, and the pipeline's
/// own exit status preserved.
pub(crate) fn write_stdout_or_exit(bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut out = std::io::stdout().lock();
    match out.write_all(bytes).and_then(|()| out.flush()) {
        Ok(()) => Ok(()),
        Err(error) if is_broken_pipe(&error) => {
            // Nothing downstream wants the rest. Leaving quietly is the
            // contract of a pipeline stage.
            std::process::exit(BROKEN_PIPE_EXIT as i32);
        }
        Err(error) => Err(error),
    }
}

/// Render one structured diagnostic finding as a text line.
pub fn print_finding(finding: &DiagnosticFinding) {
    let (mark, word) = match finding.status {
        DiagnosticStatus::Pass => (style("✓").green(), "ok"),
        DiagnosticStatus::Warn => (style("!").yellow(), "warn"),
        DiagnosticStatus::Fail => (style("✗").red(), "fail"),
        DiagnosticStatus::Unknown => (style("?").dim(), "unknown"),
        DiagnosticStatus::NotChecked => (style("-").dim(), "not checked"),
        DiagnosticStatus::NotApplicable => (style("-").dim(), "n/a"),
    };
    let name = match &finding.subject {
        Some(subject) => format!("{} {subject}", doctor::label(&finding.id)),
        None => doctor::label(&finding.id).to_string(),
    };
    let evidence = finding.evidence.join("; ");
    println!("  {mark} {:<24} [{word}] {}", name, style(&evidence).dim());
    if let Some(action) = finding.action.as_deref() {
        let sentence = doctor::action_label(action);
        if !sentence.is_empty() {
            println!("      {}", style(format!("→ {sentence}")).dim());
        }
    }
}

/// Emit one complete JSON document with the existing pretty-printed shape.
pub(crate) fn print_json<T: serde::Serialize>(value: &T) -> anyhow::Result<()> {
    let mut payload = serde_json::to_vec_pretty(value)?;
    payload.push(b'\n');
    use std::io::Write;
    let mut stream = std::io::stdout().lock();
    if let Err(error) = stream.write_all(&payload).and_then(|()| stream.flush()) {
        if !is_broken_pipe(&error) {
            return Err(error.into());
        }
        OUTPUT_FAILURE.store(BROKEN_PIPE_EXIT, std::sync::atomic::Ordering::Relaxed);
    }
    Ok(())
}

// A closed stream must not unwind a running task or skip its cleanup. Keep
// the first write failure for the CLI entry point after dispatch has returned.
static OUTPUT_FAILURE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

pub(crate) fn failure() -> Option<u8> {
    match OUTPUT_FAILURE.load(std::sync::atomic::Ordering::Relaxed) {
        0 => None,
        code => Some(code),
    }
}

pub(crate) fn line(args: std::fmt::Arguments<'_>) {
    write_args(format_args!("{args}\n"));
}

pub(crate) fn write_args(args: std::fmt::Arguments<'_>) {
    use std::io::Write;
    use std::sync::atomic::Ordering;
    if failure().is_none()
        && let Err(error) = std::io::stdout().lock().write_fmt(args)
    {
        let code = if is_broken_pipe(&error) {
            BROKEN_PIPE_EXIT
        } else {
            1
        };
        let _ = OUTPUT_FAILURE.compare_exchange(0, code, Ordering::Relaxed, Ordering::Relaxed);
    }
}

macro_rules! outln {
    () => { $crate::output::line(format_args!("")) };
    ($($arg:tt)*) => { $crate::output::line(format_args!($($arg)*)) };
}
pub(crate) use outln;
