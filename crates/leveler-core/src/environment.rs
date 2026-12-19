//! Immutable host capabilities captured by the application composition root.

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// Host environment as it stood when the composition root captured it.
///
/// Library crates read this instead of `std::env` so that a value cannot
/// change under them mid-run and so tests can supply an exact environment.
/// A snapshot never re-reads the process environment: a variable exported
/// after capture is invisible here, which is what keeps spawned children from
/// inheriting credentials that appeared late.
#[derive(Debug, Clone, Default)]
pub struct EnvSnapshot {
    values: BTreeMap<OsString, OsString>,
    current_dir: PathBuf,
    temp_dir: PathBuf,
}

impl EnvSnapshot {
    /// Capture `values` as the complete environment, with the working and
    /// temporary directories stated explicitly rather than probed.
    pub fn new(
        values: impl IntoIterator<Item = (OsString, OsString)>,
        current_dir: PathBuf,
        temp_dir: PathBuf,
    ) -> Self {
        Self {
            values: values.into_iter().collect(),
            current_dir,
            temp_dir,
        }
    }

    /// Look up a variable by exact name. Case-sensitive on every platform;
    /// see [`Self::var_os_case_insensitive`] for Windows-style lookup.
    pub fn var_os(&self, key: impl AsRef<OsStr>) -> Option<OsString> {
        self.values.get(key.as_ref()).cloned()
    }

    /// [`Self::var_os`] restricted to values that are valid UTF-8. A variable
    /// holding non-UTF-8 bytes reads as absent rather than lossily converted.
    pub fn var(&self, key: impl AsRef<OsStr>) -> Option<String> {
        self.var_os(key).and_then(|v| v.into_string().ok())
    }

    /// Every captured variable, ordered by name.
    pub fn vars_os(&self) -> impl Iterator<Item = (&OsString, &OsString)> {
        self.values.iter()
    }

    /// The working directory at capture time — not the process's current one.
    pub fn current_dir(&self) -> &Path {
        &self.current_dir
    }

    /// The temporary directory at capture time. Sandbox setup treats this as
    /// untrusted: it may itself sit inside the workspace.
    pub fn temp_dir(&self) -> &Path {
        &self.temp_dir
    }

    /// Split a `PATH`-style variable on the platform separator. Absent or
    /// empty yields an empty vector.
    pub fn paths(&self, key: impl AsRef<OsStr>) -> Vec<PathBuf> {
        self.var_os(key)
            .map(|v| std::env::split_paths(&v).collect())
            .unwrap_or_default()
    }

    /// Read a variable using Windows' case-insensitive environment semantics.
    /// Useful for immutable snapshots captured on Windows, where the host may
    /// expose `Path` rather than `PATH`.
    pub fn var_os_case_insensitive(&self, key: &str) -> Option<OsString> {
        self.values.iter().find_map(|(name, value)| {
            name.to_str()
                .is_some_and(|name| name.eq_ignore_ascii_case(key))
                .then(|| value.clone())
        })
    }

    /// [`Self::paths`] using the case-insensitive lookup of
    /// [`Self::var_os_case_insensitive`].
    pub fn paths_case_insensitive(&self, key: &str) -> Vec<PathBuf> {
        self.var_os_case_insensitive(key)
            .map(|value| std::env::split_paths(&value).collect())
            .unwrap_or_default()
    }
}

/// Whether an environment variable name looks like a credential. Applied to
/// every spawned child in addition to the explicit denylists.
pub fn is_credential_env_name(name: &str) -> bool {
    const SECRET_SUFFIXES: &[&str] = &["_API_KEY", "_TOKEN", "_SECRET", "_PASSWORD", "_CREDENTIAL"];
    let normalized = name.to_ascii_uppercase();
    SECRET_SUFFIXES.iter().any(|s| normalized.ends_with(s))
        || matches!(
            normalized.as_str(),
            "AWS_ACCESS_KEY_ID" | "AWS_SECRET_ACCESS_KEY" | "AWS_SESSION_TOKEN"
        )
}

impl EnvSnapshot {
    /// [`Self::vars_os`] with credential-named variables
    /// ([`is_credential_env_name`]) removed. Feed this to a child process
    /// after `env_clear()` so it never inherits provider secrets.
    pub fn scrubbed_vars_os(&self) -> impl Iterator<Item = (&OsString, &OsString)> {
        self.vars_os()
            .filter(|(name, _)| !name.to_str().is_some_and(is_credential_env_name))
    }
}

/// The installed [`environment`] snapshot with credential variables removed —
/// the one way to build a child-process environment.
///
/// Use as `cmd.env_clear(); cmd.envs(scrubbed_environment());` (works for both
/// `std` and `tokio` commands). Clearing first and rebuilding from the
/// immutable snapshot matters: removing only known names from the live parent
/// environment is racy — a credential exported after startup would still be
/// inherited by children (git hooks, clean/smudge filters, LSP/MCP servers,
/// user tool hooks) and could be exfiltrated by any code they run.
pub fn scrubbed_environment() -> impl Iterator<Item = (OsString, OsString)> {
    environment()
        .scrubbed_vars_os()
        .map(|(name, value)| (name.clone(), value.clone()))
}

static ENVIRONMENT: OnceLock<EnvSnapshot> = OnceLock::new();

/// Install the process-wide snapshot. The composition root calls this once,
/// before any library code reads [`environment`].
///
/// # Errors
///
/// Returns the rejected `snapshot` unchanged if one was already installed —
/// the first install wins, so a second caller cannot swap the environment out
/// from under code already running against it.
pub fn install_environment(snapshot: EnvSnapshot) -> Result<(), EnvSnapshot> {
    ENVIRONMENT.set(snapshot)
}

/// The installed process capabilities. Library-only callers get an empty,
/// deterministic snapshot and must install/pass capabilities to use host state.
pub fn environment() -> &'static EnvSnapshot {
    static EMPTY: OnceLock<EnvSnapshot> = OnceLock::new();
    ENVIRONMENT
        .get()
        .unwrap_or_else(|| EMPTY.get_or_init(EnvSnapshot::default))
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_can_read_windows_environment_names_case_insensitively() {
        let snapshot = EnvSnapshot::new(
            [(OsString::from("Path"), OsString::from("tool-bin"))],
            PathBuf::new(),
            PathBuf::new(),
        );

        assert_eq!(
            snapshot.var_os_case_insensitive("PATH"),
            Some(OsString::from("tool-bin"))
        );
    }

    #[test]
    fn credential_names_are_recognized_and_scrubbed_from_snapshots() {
        assert!(is_credential_env_name("OPENAI_API_KEY"));
        assert!(is_credential_env_name("my_service_token"));
        assert!(is_credential_env_name("AWS_SECRET_ACCESS_KEY"));
        assert!(!is_credential_env_name("PATH"));

        let snapshot = EnvSnapshot::new(
            [
                (OsString::from("HOME"), OsString::from("/h")),
                (OsString::from("FOO_API_KEY"), OsString::from("s3cret")),
            ],
            PathBuf::new(),
            PathBuf::new(),
        );
        let kept: Vec<_> = snapshot
            .scrubbed_vars_os()
            .map(|(n, _)| n.clone())
            .collect();
        assert_eq!(kept, vec![OsString::from("HOME")]);
    }
}
