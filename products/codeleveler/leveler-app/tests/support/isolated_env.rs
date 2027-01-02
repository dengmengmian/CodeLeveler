//! Shared isolated test environment for memory/MindSpace product tests.
//!
//! A writable memory test must never resolve `HOME`, `LEVELER_HOME`, the
//! MindSpace Vault, Runtime state, SQLite stores or client data directories to
//! a real user profile. Earlier fixtures that forgot to set `LEVELER_HOME`
//! wrote synthetic notes into the real Vault; this module makes the isolation
//! invariant explicit and checkable before any test writes.
//!
//! [`IsolatedTestEnv::init_process`] creates one fresh root under the test
//! target directory and points the process environment at it. [`guard_path`]
//! and [`validate_target`] fail closed when an environment variable is absent
//! or empty, when a target canonicalizes outside the test root (including via
//! symlink or `..`), or when a target overlaps the captured real user home.

#![allow(dead_code)]

use std::ffi::{OsStr, OsString};
use std::fmt;
use std::path::{Component, Path, PathBuf};
use std::sync::OnceLock;

/// Default real-user MindSpace Vault location relative to the captured home.
pub const REAL_VAULT_RELATIVE: &str = "Documents/leveler-mindspace";
/// Real Leveler home directory name relative to the captured home.
pub const REAL_LEVELER_HOME_RELATIVE: &str = ".leveler";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IsolationError {
    MissingVar(&'static str),
    EmptyVar(&'static str),
    NotAbsolute(PathBuf),
    OutsideRoot { path: PathBuf, root: PathBuf },
    OverlapsRealHome { path: PathBuf, real_home: PathBuf },
    Resolve(String),
}

impl fmt::Display for IsolationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingVar(name) => write!(f, "{name} is not set"),
            Self::EmptyVar(name) => write!(f, "{name} is empty"),
            Self::NotAbsolute(path) => write!(f, "path is not absolute: {}", path.display()),
            Self::OutsideRoot { path, root } => write!(
                f,
                "path {} resolves outside the isolated test root {}",
                path.display(),
                root.display()
            ),
            Self::OverlapsRealHome { path, real_home } => write!(
                f,
                "path {} overlaps the captured real user home {}",
                path.display(),
                real_home.display()
            ),
            Self::Resolve(message) => write!(f, "cannot resolve path: {message}"),
        }
    }
}

impl std::error::Error for IsolationError {}

/// Resolve `path` to its canonical form even when the leaf does not exist yet:
/// canonicalize the deepest existing ancestor and append the remaining
/// components lexically. A symlink component therefore resolves to its real
/// target instead of being treated as a harmless name.
fn resolve_path(path: &Path) -> Result<PathBuf, IsolationError> {
    if !path.is_absolute() {
        return Err(IsolationError::NotAbsolute(path.to_path_buf()));
    }
    let (base, missing) = {
        let mut cursor = path.to_path_buf();
        let mut missing: Vec<OsString> = Vec::new();
        loop {
            match std::fs::canonicalize(&cursor) {
                Ok(existing) => break (existing, missing),
                Err(_) => {
                    if let Some(parent) = cursor.parent() {
                        if parent == cursor {
                            return Err(IsolationError::Resolve(format!(
                                "no existing ancestor for {}",
                                path.display()
                            )));
                        }
                        if let Some(name) = cursor.file_name() {
                            missing.push(name.to_os_string());
                        }
                        cursor = parent.to_path_buf();
                    } else {
                        return Err(IsolationError::Resolve(format!(
                            "no parent for {}",
                            path.display()
                        )));
                    }
                }
            }
        }
    };
    let mut resolved = base;
    for name in missing.into_iter().rev() {
        let candidate = resolved.join(&name);
        // Reject a missing leaf that is itself a dangling symlink escaping the
        // resolved ancestor: `canonicalize` fails on dangling links, so inspect
        // the link target directly.
        if let Ok(metadata) = std::fs::symlink_metadata(&candidate)
            && metadata.file_type().is_symlink()
            && let Ok(link) = std::fs::read_link(&candidate)
        {
            let escaped = if link.is_absolute() {
                link
            } else {
                resolved.join(link)
            };
            let escaped = resolve_path(&escaped)?;
            resolved = escaped;
            continue;
        }
        resolved = candidate;
    }
    Ok(resolved)
}

fn is_within(path: &Path, root: &Path) -> bool {
    path == root || path.starts_with(root)
}

/// Validate a writable target against an explicit environment snapshot.
///
/// `target` must be absolute, must resolve inside `root`, and must not overlap
/// the captured real user home's `.leveler` or MindSpace Vault. `home` and
/// `leveler_home` must be present, non-empty, and themselves resolve inside
/// `root`; any missing or empty value fails closed.
pub fn validate_target(
    root: &Path,
    home: Option<&OsStr>,
    leveler_home: Option<&OsStr>,
    real_home: Option<&Path>,
    target: &Path,
) -> Result<PathBuf, IsolationError> {
    let canonical_root = resolve_path(root)?;
    let home = home.ok_or(IsolationError::MissingVar("HOME"))?;
    if home.is_empty() {
        return Err(IsolationError::EmptyVar("HOME"));
    }
    let leveler_home = leveler_home.ok_or(IsolationError::MissingVar("LEVELER_HOME"))?;
    if leveler_home.is_empty() {
        return Err(IsolationError::EmptyVar("LEVELER_HOME"));
    }
    for (name, value) in [("HOME", home), ("LEVELER_HOME", leveler_home)] {
        let path = resolve_path(Path::new(value))?;
        if !is_within(&path, &canonical_root) {
            return Err(IsolationError::OutsideRoot {
                path,
                root: canonical_root,
            });
        }
        let _ = name;
    }
    let resolved_target = resolve_path(target)?;
    if !is_within(&resolved_target, &canonical_root) {
        return Err(IsolationError::OutsideRoot {
            path: resolved_target,
            root: canonical_root,
        });
    }
    if let Some(real_home) = real_home {
        let real_home = resolve_path(real_home)?;
        let real_roots = [
            real_home.join(REAL_LEVELER_HOME_RELATIVE),
            real_home.join(REAL_VAULT_RELATIVE),
        ];
        for real_root in real_roots {
            if is_within(&resolved_target, &real_root) || is_within(&real_root, &resolved_target) {
                return Err(IsolationError::OverlapsRealHome {
                    path: resolved_target,
                    real_home,
                });
            }
        }
    }
    Ok(resolved_target)
}

/// Validate a child-process environment map before spawning a test child.
///
/// A child that lost `HOME`/`LEVELER_HOME`, or inherited a real path, must not
/// be treated as isolated. Returns the resolved `LEVELER_HOME` on success.
pub fn validate_child_environment(
    root: &Path,
    child_env: &[(OsString, OsString)],
    real_home: Option<&Path>,
) -> Result<PathBuf, IsolationError> {
    let find = |key: &str| {
        child_env
            .iter()
            .find(|(name, _)| name == OsStr::new(key))
            .map(|(_, value)| value.as_os_str())
    };
    validate_target(
        root,
        find("HOME"),
        find("LEVELER_HOME"),
        real_home,
        Path::new(find("LEVELER_HOME").unwrap_or(OsStr::new(""))),
    )
}

/// One isolated test root with its own HOME and Leveler home.
pub struct IsolatedTestEnv {
    root: PathBuf,
    home: PathBuf,
    leveler_home: PathBuf,
    real_home: Option<PathBuf>,
    _tempdir: tempfile::TempDir,
}

impl IsolatedTestEnv {
    /// Create a fresh isolated root without touching process environment.
    pub fn create(prefix: &str) -> Result<Self, IsolationError> {
        // Cargo exposes `CARGO_TARGET_TMPDIR` to integration tests at compile
        // time, not at runtime. Keeping the root under `target/tmp` (outside
        // the system temp dir) also keeps product tests from classifying their
        // workspace as an ephemeral temporary directory.
        let base = option_env!("CARGO_TARGET_TMPDIR")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .unwrap_or_else(std::env::temp_dir);
        std::fs::create_dir_all(&base)
            .map_err(|error| IsolationError::Resolve(error.to_string()))?;
        let tempdir = tempfile::Builder::new()
            .prefix(&format!("{prefix}-"))
            .tempdir_in(&base)
            .map_err(|error| IsolationError::Resolve(error.to_string()))?;
        let root = std::fs::canonicalize(tempdir.path())
            .map_err(|error| IsolationError::Resolve(error.to_string()))?;
        let home = root.join("home");
        let leveler_home = home.join(".leveler");
        std::fs::create_dir_all(&home)
            .and_then(|()| std::fs::create_dir_all(&leveler_home))
            .map_err(|error| IsolationError::Resolve(error.to_string()))?;
        let real_home = original_real_home();
        Ok(Self {
            root,
            home,
            leveler_home,
            real_home,
            _tempdir: tempdir,
        })
    }

    /// Initialize the process-wide isolated environment once.
    ///
    /// `HOME`, `USERPROFILE`, `LEVELER_HOME` and the XDG directories are
    /// pointed into the fresh root. The captured real home is kept for
    /// overlap checks and never modified.
    pub fn init_process(prefix: &str) -> &'static Self {
        static ENV: OnceLock<IsolatedTestEnv> = OnceLock::new();
        ENV.get_or_init(|| {
            let env = Self::create(prefix).expect("create isolated test root");
            env.apply_process_environment();
            env
        })
    }

    fn apply_process_environment(&self) {
        for (key, value) in self.child_environment() {
            // Test processes run single-threaded setup here; the crate's other
            // tests already use the same process-wide env isolation pattern.
            unsafe {
                std::env::set_var(key, value);
            }
        }
    }

    /// Environment pairs every test child process must inherit.
    pub fn child_environment(&self) -> Vec<(OsString, OsString)> {
        let pairs: Vec<(OsString, OsString)> = vec![
            (OsString::from("HOME"), self.home.clone().into_os_string()),
            (
                OsString::from("USERPROFILE"),
                self.home.clone().into_os_string(),
            ),
            (
                OsString::from("LEVELER_HOME"),
                self.leveler_home.clone().into_os_string(),
            ),
            (
                OsString::from("XDG_CONFIG_HOME"),
                self.root.join("xdg/config").into_os_string(),
            ),
            (
                OsString::from("XDG_DATA_HOME"),
                self.root.join("xdg/data").into_os_string(),
            ),
            (
                OsString::from("XDG_STATE_HOME"),
                self.root.join("xdg/state").into_os_string(),
            ),
            (
                OsString::from("XDG_CACHE_HOME"),
                self.root.join("xdg/cache").into_os_string(),
            ),
        ];
        pairs
    }

    /// Build a child command that inherits only the isolated environment
    /// (plus `PATH` so the child can find its executable).
    pub fn child_command(&self, program: &str) -> std::process::Command {
        let mut command = std::process::Command::new(program);
        command.env_clear();
        if let Some(path) = std::env::var_os("PATH") {
            command.env("PATH", path);
        }
        for (key, value) in self.child_environment() {
            command.env(key, value);
        }
        command
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn home(&self) -> &Path {
        &self.home
    }

    pub fn leveler_home(&self) -> &Path {
        &self.leveler_home
    }

    pub fn real_home(&self) -> Option<&Path> {
        self.real_home.as_deref()
    }

    /// Guard a writable target using the current process environment.
    pub fn guard_path(&self, target: &Path) -> Result<PathBuf, IsolationError> {
        let home = std::env::var_os("HOME");
        let leveler_home = std::env::var_os("LEVELER_HOME");
        validate_target(
            &self.root,
            home.as_deref(),
            leveler_home.as_deref(),
            self.real_home.as_deref(),
            target,
        )
    }
}

/// The host's real home captured before any test mutates `HOME`. Cached so
/// creating a second test root after `init_process` still compares against the
/// real user profile rather than the first test root.
fn original_real_home() -> Option<PathBuf> {
    static REAL_HOME: OnceLock<Option<PathBuf>> = OnceLock::new();
    REAL_HOME
        .get_or_init(|| {
            std::env::var_os("HOME")
                .filter(|value| !value.is_empty())
                .or_else(|| std::env::var_os("USERPROFILE").filter(|value| !value.is_empty()))
                .map(PathBuf::from)
        })
        .clone()
}

/// Whether `path` contains a `..` component that would redirect a relative or
/// unnormalized path; callers use this for early diagnostics.
pub fn has_parent_redirect(path: &Path) -> bool {
    path.components()
        .any(|component| matches!(component, Component::ParentDir))
        || path
            .to_string_lossy()
            .split(['/', '\\'])
            .any(|component| component == "..")
}
