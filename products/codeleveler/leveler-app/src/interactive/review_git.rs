//! Safe host-side Git execution for manual review.
//!
//! Review scope resolution and snapshot preparation run in the HOST process,
//! outside the reviewer's sandbox. A repository or a user's Git configuration
//! can therefore attach external programs (filters, external diff, textconv,
//! fsmonitor, hooks) to ordinary read commands. Every host Git call here goes
//! through one contract:
//!
//! - a scrubbed, allowlisted environment (`env_clear`, no `GIT_*` injection,
//!   no provider credentials);
//! - hooks disabled, fsmonitor disabled, pager disabled, replace refs ignored,
//!   lazy fetch disabled, optional index writes disabled, all transports
//!   disabled;
//! - filter drivers discovered from the effective config are neutralised
//!   (their clean/smudge/process commands are overridden empty);
//! - every stdout/stderr read has a deadline; a hung helper is killed.
//!
//! Callers still pass `--no-ext-diff` and `--no-textconv` on diff/show, which
//! Git only accepts on those subcommands.

use std::ffi::OsStr;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

/// Upper bound for one host Git operation. Scope resolution and snapshot
/// materialization are bounded so one repository cannot stall a review forever.
pub(super) const HOST_GIT_TIMEOUT: Duration = Duration::from_secs(120);

/// The few environment variables Git legitimately needs on each platform. Every
/// other variable (including every `GIT_*`, token and provider key) is dropped.
const ENV_ALLOWLIST: &[&str] = &[
    "PATH",
    "HOME",
    "USERPROFILE",
    "HOMEDRIVE",
    "HOMEPATH",
    "TMPDIR",
    "TMP",
    "TEMP",
    "SystemRoot",
    "SystemDrive",
    "ComSpec",
    "PATHEXT",
    "LANG",
    "LC_ALL",
    "LC_CTYPE",
    "XDG_CONFIG_HOME",
    "APPDATA",
    "LOCALAPPDATA",
];

fn env_allowed(name: &str) -> bool {
    ENV_ALLOWLIST
        .iter()
        .any(|allowed| allowed.eq_ignore_ascii_case(name))
}

pub(super) fn hooks_disabled_path() -> &'static str {
    if cfg!(windows) { "NUL" } else { "/dev/null" }
}

/// Build the base command (environment + safety `-c` overrides) without
/// per-repository filter overrides yet.
fn base_command(dir: &Path) -> Command {
    let mut command = Command::new("git");
    command.env_clear();
    for (name, value) in leveler_core::scrubbed_environment() {
        if name.to_str().is_some_and(env_allowed) {
            command.env(&name, &value);
        }
    }
    command
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .env("GIT_PAGER", "cat")
        .env("PAGER", "cat")
        .env("LC_ALL", "C")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .arg("-C")
        .arg(dir);
    command.args([
        "-c",
        "core.fsmonitor=false",
        "-c",
        "core.pager=cat",
        "-c",
        "protocol.allow=never",
        "-c",
        "core.quotepath=false",
    ]);
    command
        .arg("-c")
        .arg(format!("core.hooksPath={}", hooks_disabled_path()));
    command
}

/// One repository's safe Git invoker. Constructing it discovers the configured
/// filter drivers once so every command in this operation overrides them.
pub(super) struct SafeGit {
    dir: PathBuf,
    filter_overrides: Vec<(String, String)>,
}

impl SafeGit {
    pub(super) fn open(dir: &Path) -> Self {
        let mut filter_overrides = Vec::new();
        let mut probe = base_command(dir);
        probe.args([
            "config",
            "--name-only",
            "--get-regexp",
            r"^filter\..*\.(clean|smudge|process)$",
        ]);
        if let Ok(output) = output_with_timeout(probe, Duration::from_secs(10))
            && output.status.success()
        {
            let mut drivers: Vec<String> = Vec::new();
            for line in String::from_utf8_lossy(&output.stdout).lines() {
                let key = line.trim();
                let Some(rest) = key.strip_prefix("filter.") else {
                    continue;
                };
                let name = rest
                    .strip_suffix(".clean")
                    .or_else(|| rest.strip_suffix(".smudge"))
                    .or_else(|| rest.strip_suffix(".process"));
                if let Some(name) = name
                    && !name.is_empty()
                    && !name
                        .chars()
                        .any(|c| c.is_control() || c == '=' || c == '\0')
                {
                    drivers.push(name.to_string());
                }
            }
            drivers.sort();
            drivers.dedup();
            for driver in drivers {
                filter_overrides.push((format!("filter.{driver}.clean"), String::new()));
                filter_overrides.push((format!("filter.{driver}.smudge"), String::new()));
                filter_overrides.push((format!("filter.{driver}.process"), String::new()));
                filter_overrides.push((format!("filter.{driver}.required"), "false".to_string()));
            }
        }
        Self {
            dir: dir.to_path_buf(),
            filter_overrides,
        }
    }

    pub(super) fn command<I, S>(&self, args: I) -> Command
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        let mut command = base_command(&self.dir);
        for (key, value) in &self.filter_overrides {
            command.arg("-c").arg(format!("{key}={value}"));
        }
        command.args(args);
        command
    }

    pub(super) fn run_str(&self, args: &[&str]) -> Result<Output, String> {
        self.run_os(&args.iter().map(OsStr::new).collect::<Vec<_>>())
    }

    pub(super) fn run_os(&self, args: &[&OsStr]) -> Result<Output, String> {
        output_with_timeout(self.command(args), HOST_GIT_TIMEOUT)
    }

    pub(super) fn stdout_bytes_str(&self, args: &[&str]) -> Result<Vec<u8>, String> {
        let output = self.run_str(args)?;
        if !output.status.success() {
            return Err(format!(
                "git {} 失败: {}",
                args.join(" "),
                String::from_utf8_lossy(&output.stderr).trim()
            ));
        }
        Ok(output.stdout)
    }

    pub(super) fn stdout_bytes_os(&self, args: &[&OsStr]) -> Result<Vec<u8>, String> {
        let output = self.run_os(args)?;
        if !output.status.success() {
            return Err(format!(
                "git 退出状态 {:?}: {}",
                output.status.code(),
                String::from_utf8_lossy(&output.stderr).trim()
            ));
        }
        Ok(output.stdout)
    }

    pub(super) fn stdout_str(&self, args: &[&str]) -> Option<String> {
        self.stdout_bytes_str(args)
            .ok()
            .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
    }
}

/// Run a prepared command, read both pipes on helper threads and enforce a
/// wall-clock deadline. A timed-out process is killed and reaped.
pub(super) fn output_with_timeout(
    mut command: Command,
    timeout: Duration,
) -> Result<Output, String> {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command
        .spawn()
        .map_err(|error| format!("git 启动失败: {error}"))?;
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let stdout_reader = std::thread::spawn(move || {
        let mut buffer = Vec::new();
        if let Some(mut pipe) = stdout {
            let _ = pipe.read_to_end(&mut buffer);
        }
        buffer
    });
    let stderr_reader = std::thread::spawn(move || {
        let mut buffer = Vec::new();
        if let Some(mut pipe) = stderr {
            let _ = pipe.read_to_end(&mut buffer);
        }
        buffer
    });
    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if started.elapsed() >= timeout {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = stdout_reader.join();
                    let _ = stderr_reader.join();
                    return Err(format!("git 操作超过 {} 秒上限，已终止", timeout.as_secs()));
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = stdout_reader.join();
                let _ = stderr_reader.join();
                return Err(format!("等待 git 进程失败: {error}"));
            }
        }
    };
    let stdout = stdout_reader.join().unwrap_or_default();
    let stderr = stderr_reader.join().unwrap_or_default();
    Ok(Output {
        status,
        stdout,
        stderr,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn a_hung_helper_is_killed_at_the_deadline() {
        let mut command = Command::new("sh");
        command.args(["-c", "sleep 30"]);
        let started = Instant::now();
        let error = output_with_timeout(command, Duration::from_millis(200)).unwrap_err();
        assert!(error.contains("超过"), "{error}");
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "the timeout must kill the process, not wait for it"
        );
    }

    #[test]
    fn a_git_environment_never_inherits_a_git_override() {
        let dir = std::env::temp_dir();
        let command = base_command(&dir);
        let env: Vec<_> = command
            .get_envs()
            .filter_map(|(name, value)| {
                Some((
                    name.to_string_lossy().into_owned(),
                    value?.to_string_lossy().into_owned(),
                ))
            })
            .collect();
        assert!(
            env.iter().all(|(name, _)| !name.starts_with("GIT_DIR")),
            "{env:?}"
        );
        assert!(
            env.iter()
                .any(|(name, value)| name == "GIT_OPTIONAL_LOCKS" && value == "0"),
            "{env:?}"
        );
    }
}
