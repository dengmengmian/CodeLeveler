//! Product environment resolution and Git subprocesses.
pub use leveler_core::environment::*;
use std::{
    ffi::OsString,
    path::{Path, PathBuf},
};

/// Run `git <args>` in `repo` with a credential-scrubbed environment and
/// return its stdout. `None` when git cannot be spawned or exits non-zero;
/// stderr is discarded — callers that need it should run git themselves
/// (still via [`scrubbed_environment`]).
pub fn git_stdout(repo: &Path, args: &[&str]) -> Option<String> {
    let mut command = std::process::Command::new("git");
    command
        .args(args)
        .current_dir(repo)
        .stdin(std::process::Stdio::null())
        .env_clear()
        .envs(scrubbed_environment());
    let out = command.output().ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Run a `git diff` that is expected to report differences, and return its
/// stdout.
///
/// `git diff --no-index` (and `--exit-code`) signal "the files differ" with
/// exit status 1, which [`git_stdout`] cannot distinguish from a real failure
/// — it would throw away the diff it just produced. Status 1 is a result here;
/// anything above it is still an error. Same credential scrubbing as
/// [`git_stdout`].
pub fn git_diff_stdout(repo: &Path, args: &[&str]) -> Option<String> {
    let mut command = std::process::Command::new("git");
    command
        .args(args)
        .current_dir(repo)
        .stdin(std::process::Stdio::null())
        .env_clear()
        .envs(scrubbed_environment());
    let out = command.output().ok()?;
    match out.status.code() {
        Some(0 | 1) => Some(String::from_utf8_lossy(&out.stdout).into_owned()),
        _ => None,
    }
}

/// The global CodeLeveler home directory — `$LEVELER_HOME`, else `$HOME/.leveler`,
/// else `%USERPROFILE%\.leveler` (Windows). `None` when no home is known.
///
/// The single source of this resolution order. Callers pass their own env
/// lookup so each keeps its source (live `std::env` vs the installed snapshot);
/// only the order — including the `USERPROFILE` fallback — lives here, so the
/// surfaces cannot drift apart (which previously dropped `USERPROFILE` on
/// Windows in some places but not others).
pub fn leveler_home_dir_from<F>(var_os: F) -> Option<PathBuf>
where
    F: Fn(&str) -> Option<OsString>,
{
    if let Some(h) = var_os("LEVELER_HOME").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(h));
    }
    var_os("HOME")
        .filter(|v| !v.is_empty())
        .or_else(|| var_os("USERPROFILE").filter(|v| !v.is_empty()))
        .map(|h| PathBuf::from(h).join(".leveler"))
}

/// [`leveler_home_dir_from`] resolved against an [`EnvSnapshot`].
pub fn leveler_home_dir(env: &EnvSnapshot) -> Option<PathBuf> {
    leveler_home_dir_from(|k| env.var_os(k))
}

/// Provider credential variables scrubbed from every spawned process even when
/// the name alone would not look credential-shaped.
pub const SECRET_ENV_DENYLIST: &[&str] = &[
    "DEEPSEEK_API_KEY",
    "BIGMODEL_API_KEY",
    "OPENAI_API_KEY",
    "ANTHROPIC_API_KEY",
    "GEMINI_API_KEY",
    "GROQ_API_KEY",
];

#[cfg(test)]
mod tests {
    use super::*;
    fn lookup<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<OsString> + 'a {
        move |k| {
            pairs
                .iter()
                .find(|(key, _)| *key == k)
                .map(|(_, v)| OsString::from(*v))
        }
    }

    /// `git_stdout` against a real repository: stdout on success, `None` on a
    /// non-zero exit (bad ref) and on a non-repository directory.
    #[test]
    fn git_stdout_returns_stdout_on_success_and_none_on_failure() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path();
        let git = |args: &[&str]| {
            let out = std::process::Command::new("git")
                .args(args)
                .current_dir(repo)
                .output()
                .expect("run git");
            assert!(out.status.success(), "git {args:?}: {out:?}");
        };
        git(&["init", "-q"]);
        git(&["config", "user.email", "t@t"]);
        git(&["config", "user.name", "t"]);
        std::fs::write(repo.join("f.txt"), "x").unwrap();
        git(&["add", "."]);
        git(&["commit", "-qm", "base"]);

        let head = git_stdout(repo, &["rev-parse", "HEAD"]).expect("HEAD exists");
        assert_eq!(head.trim().len(), 40, "full sha, got {head:?}");

        // Non-zero exit → None.
        assert_eq!(git_stdout(repo, &["rev-parse", "no-such-ref-xyz"]), None);

        // Not a repository → None.
        let empty = tempfile::tempdir().unwrap();
        assert_eq!(git_stdout(empty.path(), &["rev-parse", "HEAD"]), None);
    }

    #[test]
    fn resolution_order_prefers_leveler_home_then_home_then_userprofile() {
        assert_eq!(
            leveler_home_dir_from(lookup(&[("LEVELER_HOME", "/lh"), ("HOME", "/h")])),
            Some(PathBuf::from("/lh"))
        );
        assert_eq!(
            leveler_home_dir_from(lookup(&[("HOME", "/h"), ("USERPROFILE", "/u")])),
            Some(PathBuf::from("/h/.leveler"))
        );
        // USERPROFILE is the Windows fallback that used to be dropped.
        assert_eq!(
            leveler_home_dir_from(lookup(&[("USERPROFILE", "/u")])),
            Some(PathBuf::from("/u/.leveler"))
        );
        assert_eq!(leveler_home_dir_from(lookup(&[])), None);
        // Empty values are skipped, not treated as a set home.
        assert_eq!(
            leveler_home_dir_from(lookup(&[("LEVELER_HOME", ""), ("HOME", "/h")])),
            Some(PathBuf::from("/h/.leveler"))
        );
    }
}
