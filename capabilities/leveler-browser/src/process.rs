//! Minimal child-process environment and diagnostics for browser backends.

use std::ffi::OsString;

use leveler_core::EnvSnapshot;

/// Environment variables a browser or driver process may need to operate
/// normally. Anything not listed here — provider keys, daemon tokens, CI and
/// test secrets, unrelated service credentials — is never inherited.
const UNIX_ALLOWED: &[&str] = &[
    "HOME",
    "PATH",
    "TMPDIR",
    "TMP",
    "TEMP",
    "LANG",
    "LC_ALL",
    "LC_CTYPE",
    "LC_MESSAGES",
    "TZ",
    "USER",
    "LOGNAME",
    "__CF_USER_TEXT_ENCODING",
    "DISPLAY",
    "WAYLAND_DISPLAY",
    "XDG_RUNTIME_DIR",
    "XDG_SESSION_TYPE",
    "XDG_CONFIG_HOME",
    "XDG_CACHE_HOME",
    "XDG_DATA_DIRS",
    "DBUS_SESSION_BUS_ADDRESS",
    "SSL_CERT_FILE",
    "SSL_CERT_DIR",
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "ALL_PROXY",
    "NO_PROXY",
    "http_proxy",
    "https_proxy",
    "all_proxy",
    "no_proxy",
];

const WINDOWS_ALLOWED: &[&str] = &[
    "SystemRoot",
    "windir",
    "SystemDrive",
    "ComSpec",
    "PATH",
    "PATHEXT",
    "TEMP",
    "TMP",
    "USERPROFILE",
    "HOMEDRIVE",
    "HOMEPATH",
    "LOCALAPPDATA",
    "APPDATA",
    "ProgramFiles",
    "ProgramFiles(x86)",
    "ProgramData",
    "USERNAME",
    "OS",
    "PROCESSOR_ARCHITECTURE",
    "NUMBER_OF_PROCESSORS",
    "LANG",
    "LC_ALL",
    "SSL_CERT_FILE",
    "SSL_CERT_DIR",
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "ALL_PROXY",
    "NO_PROXY",
    "http_proxy",
    "https_proxy",
    "all_proxy",
    "no_proxy",
];

/// Build the minimal allowlisted environment for a browser/driver child from
/// the frozen host snapshot. Case-insensitive on Windows, exact elsewhere.
pub(crate) fn browser_child_env(env: &EnvSnapshot) -> Vec<(OsString, OsString)> {
    let allowed: &[&str] = if cfg!(windows) {
        WINDOWS_ALLOWED
    } else {
        UNIX_ALLOWED
    };
    env.vars_os()
        .filter(|(key, _)| {
            let Some(name) = key.to_str() else {
                return false;
            };
            if cfg!(windows) {
                allowed
                    .iter()
                    .any(|candidate| candidate.eq_ignore_ascii_case(name))
            } else {
                allowed.contains(&name)
            }
        })
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect()
}

/// Bound and flatten a diagnostics excerpt. Control bytes and terminal escapes
/// are replaced, and the result never exceeds `max_chars` characters.
pub(crate) fn bounded_excerpt(raw: &str, max_chars: usize) -> String {
    let mut out = String::new();
    for ch in raw.chars().take(max_chars) {
        let cleaned = if ch == '\t' || ch == '\r' || ch == '\n' {
            ' '
        } else if ch.is_control() {
            '\u{fffd}'
        } else {
            ch
        };
        out.push(cleaned);
    }
    let compact = out.split_whitespace().collect::<Vec<_>>().join(" ");
    compact.trim().to_string()
}

/// Model-visible executable label: basename only, never the host path.
pub(crate) fn executable_label(path: &std::path::Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "browser".into())
}

/// Replace any occurrence of the program path in diagnostic text with its
/// basename so model-visible errors do not disclose host directory layout.
pub(crate) fn redact_program_path(text: &str, path: &std::path::Path) -> String {
    let label = executable_label(path);
    let mut out = text.replace(&path.to_string_lossy().into_owned(), &label);
    if let Ok(canonical) = std::fs::canonicalize(path) {
        let canonical_text = canonical.to_string_lossy().into_owned();
        if canonical_text != path.to_string_lossy() {
            out = out.replace(&canonical_text, &label);
        }
    }
    out
}

#[cfg(unix)]
pub(crate) fn exit_status_text(status: std::process::ExitStatus) -> String {
    use std::os::unix::process::ExitStatusExt;
    match (status.code(), status.signal()) {
        (Some(code), _) => format!("exit code {code}"),
        (None, Some(signal)) => format!("signal {signal}"),
        (None, None) => "unknown exit status".into(),
    }
}

#[cfg(not(unix))]
pub(crate) fn exit_status_text(status: std::process::ExitStatus) -> String {
    match status.code() {
        Some(code) => format!("exit code {code}"),
        None => "unknown exit status".into(),
    }
}

/// Crash-orphan cleanup for an owned browser process group.
///
/// Mirrors the generic runtime command guard (`leveler-execution`):
/// on Unix without PDEATHSIG, a tiny `/bin/sh` process holds the read end of a
/// pipe whose write end lives in this host process for the child's lifetime.
/// Normal shutdown publishes the disarming byte; EOF without it means the
/// host was killed (including SIGKILL), so the guard kills only the browser's
/// own process group. The capability crate keeps its own copy because it must
/// not depend on the coding execution domain.
#[cfg(unix)]
pub(crate) struct OrphanGuard {
    child: std::process::Child,
    disarmed: bool,
}

#[cfg(unix)]
pub(crate) fn spawn_orphan_guard(pgid: i32) -> Result<OrphanGuard, String> {
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};

    if pgid <= 0 {
        return Err("invalid browser process group for orphan cleanup".into());
    }
    let mut command = Command::new("/bin/sh");
    command
        .arg("-c")
        .arg("if read -r _; then exit 0; fi; /bin/kill -KILL -- \"$1\" 2>/dev/null; exit 0")
        .arg("leveler-browser-orphan-guard")
        .arg(format!("-{pgid}"))
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .env_clear();
    command.process_group(0);
    let child = command
        .spawn()
        .map_err(|error| format!("cannot establish browser orphan guard: {error}"))?;
    Ok(OrphanGuard {
        child,
        disarmed: false,
    })
}

#[cfg(unix)]
impl OrphanGuard {
    /// Normal completion: the browser tree (and its descendants) is already
    /// gone, so no signal should be sent when the guard exits.
    pub(crate) fn disarm(mut self) {
        use std::io::Write as _;
        if let Some(mut stdin) = self.child.stdin.take() {
            let _ = stdin.write_all(b"D\n");
        }
        let _ = self.child.wait();
        self.disarmed = true;
    }
}

#[cfg(unix)]
impl Drop for OrphanGuard {
    fn drop(&mut self) {
        if self.disarmed {
            return;
        }
        // Closing the pipe is the fail-safe: a dropped host or panicking
        // cleanup still terminates the owned browser group.
        drop(self.child.stdin.take());
        let _ = self.child.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env_with(extra: &[(&str, &str)]) -> EnvSnapshot {
        let mut values: Vec<(OsString, OsString)> = vec![
            (OsString::from("PATH"), OsString::from("/usr/bin")),
            (OsString::from("HOME"), OsString::from("/home/test")),
            (OsString::from("LANG"), OsString::from("en_US.UTF-8")),
        ];
        for (key, value) in extra {
            values.push((OsString::from(key), OsString::from(value)));
        }
        EnvSnapshot::new(
            values,
            std::path::PathBuf::from("/tmp"),
            std::path::PathBuf::from("/tmp"),
        )
    }

    #[cfg(unix)]
    #[test]
    fn child_environment_is_allowlisted_not_blacklisted() {
        let env = env_with(&[
            ("OPENAI_API_KEY", "secret-1"),
            ("R1A_PROBE_SECRET", "secret-2"),
            ("UNRELATED_SERVICE_TOKEN", "secret-3"),
            ("TMPDIR", "/tmp"),
            ("HTTP_PROXY", "http://proxy.invalid:8080"),
            ("SHELL", "/bin/zsh"),
        ]);
        let child: std::collections::HashMap<_, _> = browser_child_env(&env).into_iter().collect();
        assert_eq!(
            child.get(&OsString::from("PATH")),
            Some(&OsString::from("/usr/bin"))
        );
        assert_eq!(
            child.get(&OsString::from("HOME")),
            Some(&OsString::from("/home/test"))
        );
        assert_eq!(
            child.get(&OsString::from("TMPDIR")),
            Some(&OsString::from("/tmp"))
        );
        assert_eq!(
            child.get(&OsString::from("HTTP_PROXY")),
            Some(&OsString::from("http://proxy.invalid:8080"))
        );
        for key in [
            "OPENAI_API_KEY",
            "R1A_PROBE_SECRET",
            "UNRELATED_SERVICE_TOKEN",
            "SHELL",
        ] {
            assert!(!child.contains_key(&OsString::from(key)), "{key} leaked");
        }
    }

    #[cfg(unix)]
    #[test]
    fn orphan_guard_kills_the_group_when_the_owner_pipe_closes_without_disarm() {
        use std::os::unix::process::CommandExt;
        let mut child = std::process::Command::new("sleep")
            .arg("30")
            .process_group(0)
            .spawn()
            .expect("spawn guarded child");
        let pgid = child.id() as i32;
        let mut guard = spawn_orphan_guard(pgid).unwrap();
        // Simulate host death: close the write end without the disarm byte.
        drop(guard.child.stdin.take());
        let _ = guard.child.wait();
        guard.disarmed = true;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            if child.try_wait().unwrap().is_some() {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "guard did not kill group"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let _ = child.kill();
        let _ = child.wait();
    }

    #[cfg(unix)]
    #[test]
    fn orphan_guard_disarm_does_not_kill_a_running_group() {
        use std::os::unix::process::CommandExt;
        let mut child = std::process::Command::new("sleep")
            .arg("30")
            .process_group(0)
            .spawn()
            .expect("spawn guarded child");
        let guard = spawn_orphan_guard(child.id() as i32).unwrap();
        guard.disarm();
        assert!(
            child.try_wait().unwrap().is_none(),
            "disarmed guard sent a signal"
        );
        let _ = child.kill();
        let _ = child.wait();
    }

    #[test]
    fn diagnostic_excerpt_is_bounded_and_single_line() {
        let raw = "first\nsecond\x1b[31m\tthird";
        let excerpt = bounded_excerpt(raw, 24);
        assert!(excerpt.chars().count() <= 24, "{excerpt}");
        assert!(
            !excerpt.contains('\n') && !excerpt.contains('\x1b'),
            "{excerpt:?}"
        );
        assert!(excerpt.starts_with("first second"));
    }
    #[cfg(windows)]
    #[test]
    fn child_environment_keeps_the_windows_allowlist_and_drops_secrets() {
        let env = env_with(&[
            ("SystemRoot", r"C:\Windows"),
            ("OPENAI_API_KEY", "secret-1"),
            ("HOME", "/home/test"),
        ]);
        let child: std::collections::HashMap<_, _> = browser_child_env(&env).into_iter().collect();
        assert_eq!(
            child.get(&OsString::from("SystemRoot")),
            Some(&OsString::from(r"C:\Windows"))
        );
        assert!(!child.contains_key(&OsString::from("HOME")));
        assert!(!child.contains_key(&OsString::from("OPENAI_API_KEY")));
    }
}
