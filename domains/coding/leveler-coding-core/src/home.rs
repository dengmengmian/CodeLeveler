//! The single authority for every CodeLeveler-owned filesystem path.
//!
//! [`LevelerHome`] resolves the global home once (`$LEVELER_HOME`, else
//! `$HOME/.leveler`, else `%USERPROFILE%\.leveler`, else a process-local temp
//! dir) and derives every canonical sub-path from it. Business crates must ask
//! `LevelerHome` for a directory instead of joining onto the home root
//! themselves — that is what keeps the layout coherent and the workspace clean.
//!
//! Namespaces (lazy-created — asking for a path never makes a directory):
//!
//! ```text
//! <root>/
//! ├── config.toml                 global user config
//! ├── memory/                     cross-session memory store
//! ├── state/   projects/<id>/ · remote/            durable state
//! ├── run/     sockets/ · locks/ · sandboxes/       ephemeral runtime coordination
//! ├── cache/   tools/                               disposable, rebuildable
//! ├── runtimes/                                     managed execution deps (reserved)
//! └── logs/    leveler.log · crash/ · daemon/<id>.log   diagnostics only
//! ```
//!
//! Per-project *durable* state lives under `state/projects/<id>/`; the physical
//! location is global even though the ownership is project-scoped. User-authored
//! project config (`<repo>/.leveler/...`, `AGENTS.md`) is NOT owned here — it is
//! committable workspace content the runtime only reads.

use std::path::{Path, PathBuf};

use crate::EnvSnapshot;

/// Resolve a possibly relative path against the process cwd before comparing.
/// A relative `LEVELER_HOME` otherwise compares as "outside" every absolute
/// repository even when it lands inside the current checkout.
pub fn resolve_for_trust_comparison(path: &Path) -> PathBuf {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    };
    canonicalize_lenient(&absolute)
}

/// Canonicalize the deepest ancestor that exists and re-append the components
/// that do not.
///
/// `std::fs::canonicalize` refuses a path that has not been created yet. Keeping
/// the caller's spelling for that case disagrees with the existing repository
/// root it is compared against: on macOS `/var` is a symlink to `/private/var`,
/// so a missing home inside a temp-rooted repository read as outside it — the
/// fail-open direction for the in-repo configuration trust gate.
fn canonicalize_lenient(path: &Path) -> PathBuf {
    let mut missing: Vec<std::ffi::OsString> = Vec::new();
    let mut cursor = path;
    loop {
        if let Ok(canonical) = cursor.canonicalize() {
            let mut resolved = canonical;
            for name in missing.iter().rev() {
                resolved.push(name);
            }
            return resolved;
        }
        match (cursor.parent(), cursor.file_name()) {
            (Some(parent), Some(name)) => {
                missing.push(name.to_owned());
                cursor = parent;
            }
            // No component of the path resolves (or this is a filesystem
            // root): the caller's spelling is the only one available.
            _ => return path.to_path_buf(),
        }
    }
}

/// The resolved global CodeLeveler home and the authority for its sub-paths.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LevelerHome {
    root: PathBuf,
}

impl LevelerHome {
    /// Resolve the home from the environment. Infallible: when no `HOME`/
    /// `USERPROFILE` is set (CI, sandboxes) it falls back to a process-local
    /// temp dir so the runtime always has a coherent, workspace-external home
    /// rather than each caller inventing its own fallback.
    pub fn resolve(env: &EnvSnapshot) -> Self {
        let root = crate::leveler_home_dir(env).unwrap_or_else(|| {
            env.temp_dir()
                .join(format!("leveler-{}", std::process::id()))
        });
        Self { root }
    }

    /// Resolve only when the environment names a home. Callers that must not
    /// treat the temp-dir fallback as a real user home (OS wakeup
    /// registration, for example) use this instead of rebuilding the
    /// resolution order from the bare resolver.
    pub fn resolve_optional(env: &EnvSnapshot) -> Option<Self> {
        crate::leveler_home_dir(env).map(Self::from_root)
    }

    /// Wrap an already-known home root (tests, explicit `--home`, an injected
    /// path). Prefer [`Self::resolve`] for the normal path.
    pub fn from_root(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// The home root itself. Avoid joining onto this directly in business code —
    /// use a named accessor so new top-level entries stay reviewable.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Global user configuration file (`config.toml`).
    pub fn config_file(&self) -> PathBuf {
        self.root.join("config.toml")
    }

    /// User-authored global skills: `skills/`. User-owned config, not state.
    pub fn skills_dir(&self) -> PathBuf {
        self.root.join("skills")
    }

    /// Host-generated credentials the person may read: `secrets/`, one
    /// owner-only session directory per session. Never part of configuration
    /// and never a model-visible path by itself.
    pub fn secrets_dir(&self) -> PathBuf {
        self.root.join("secrets")
    }

    // ── state/ — durable ────────────────────────────────────────────────────

    /// Durable-state root: `state/`.
    pub fn state_dir(&self) -> PathBuf {
        self.root.join("state")
    }

    /// Cross-session memory store root: `memory/`.
    ///
    /// A sibling of `state/`. It holds only topic/inbox Markdown, the generated
    /// `MEMORY.md`, and the memory SQLite state.
    pub fn memory_dir(&self) -> PathBuf {
        self.root.join("memory")
    }

    /// Global schedule definitions, occurrences and run history. User-global
    /// because a schedule can exist before any project is open; the workspace
    /// it names selects the runtime that executes it.
    pub fn schedules_database(&self) -> PathBuf {
        self.state_dir().join("schedules.db")
    }

    /// Persistent Bot domain root (`bots/`): Bot store plus per-Bot SOUL files.
    /// User-global because a Bot outlives the client or workspace that created it.
    pub fn bots_dir(&self) -> PathBuf {
        self.root.join("bots")
    }

    /// Persistent Bot SQLite store (`bots/bots.db`).
    pub fn bots_database(&self) -> PathBuf {
        self.bots_dir().join("bots.db")
    }

    /// Per-user skill activation preferences (`state/skills.toml`).
    ///
    /// User-global and workspace-independent: a Skill keeps its identity across
    /// projects, so disabling it here must not need a workspace. Written by
    /// `leveler-skills`; deliberately not part of `config.toml`.
    pub fn skills_preferences_file(&self) -> PathBuf {
        self.state_dir().join("skills.toml")
    }

    /// Durable state for the source with no primary workspace.
    pub fn no_workspace_state_dir(&self) -> PathBuf {
        self.state_dir().join("no-workspace")
    }

    /// All per-project durable state: `state/projects/`.
    pub fn projects_dir(&self) -> PathBuf {
        self.state_dir().join("projects")
    }

    /// One project's durable state root: `state/projects/<project_id>/`.
    pub fn project_state_dir(&self, project_id: &str) -> PathBuf {
        self.projects_dir().join(project_id)
    }

    /// Server-mode exclusive home lock: `run/server.lock`.
    ///
    /// Held with an exclusive advisory lock for the whole lifetime of a
    /// `leveler server` instance so two instances can never share a home
    /// (schedules.db, memory, config, project state).
    pub fn server_lock(&self) -> PathBuf {
        self.run_dir().join("server.lock")
    }

    // ── run/ — ephemeral runtime coordination ───────────────────────────────

    /// Ephemeral runtime-coordination root: `run/`.
    pub fn run_dir(&self) -> PathBuf {
        self.root.join("run")
    }

    /// Daemon Unix sockets: `run/sockets/`. Kept short (a per-repo hash, not the
    /// long project id) so paths stay under macOS `SUN_LEN`.
    pub fn sockets_dir(&self) -> PathBuf {
        self.run_dir().join("sockets")
    }

    /// Advisory workspace edit-locks: `run/locks/`.
    pub fn locks_dir(&self) -> PathBuf {
        self.run_dir().join("locks")
    }

    /// Per-command sandbox scratch: `run/sandboxes/`.
    pub fn sandboxes_dir(&self) -> PathBuf {
        self.run_dir().join("sandboxes")
    }

    // ── cache/ — disposable ─────────────────────────────────────────────────

    /// Disposable-cache root: `cache/`.
    pub fn cache_dir(&self) -> PathBuf {
        self.root.join("cache")
    }

    /// Disposable tool/build caches: `cache/tools/`.
    pub fn tool_cache_dir(&self) -> PathBuf {
        self.cache_dir().join("tools")
    }

    // ── runtimes/ — managed execution dependencies (reserved) ───────────────

    /// Managed execution-dependency root (reserved): `runtimes/`.
    pub fn runtimes_dir(&self) -> PathBuf {
        self.root.join("runtimes")
    }

    // ── logs/ — diagnostics only ────────────────────────────────────────────

    /// Diagnostics root: `logs/`.
    pub fn logs_dir(&self) -> PathBuf {
        self.root.join("logs")
    }

    /// Main append log: `logs/leveler.log`.
    pub fn main_log(&self) -> PathBuf {
        self.logs_dir().join("leveler.log")
    }

    /// Panic/crash records: `logs/crash/`.
    pub fn crash_dir(&self) -> PathBuf {
        self.logs_dir().join("crash")
    }

    /// Per-project daemon logs: `logs/daemon/`.
    pub fn daemon_logs_dir(&self) -> PathBuf {
        self.logs_dir().join("daemon")
    }

    /// OS-wakeup driver logs: `logs/schedule/`.
    pub fn schedule_logs_dir(&self) -> PathBuf {
        self.logs_dir().join("schedule")
    }

    /// One project's daemon log: `logs/daemon/<project_id>.log`.
    pub fn daemon_log(&self, project_id: &str) -> PathBuf {
        self.daemon_logs_dir().join(format!("{project_id}.log"))
    }
}

/// Marker file inside a tool-cache entry whose mtime is its last-used time.
///
/// Written by the execution layer whenever a workspace's cache is prepared, and
/// read by GC. Kept as one named constant so the writer and the GC cannot drift
/// apart on the spelling.
pub const TOOL_CACHE_LAST_USED_FILE: &str = ".leveler-last-used";

/// Advisory lock file inside a tool-cache entry.
///
/// A command preparing the cache takes a **shared** lock for the lifetime of the
/// command; a garbage collector takes an **exclusive** lock before removing the
/// entry, so a cache in use is never deleted. Shared (not exclusive) on the
/// command side because several commands may legitimately reuse one workspace's
/// cache at the same time.
pub const TOOL_CACHE_LOCK_FILE: &str = ".leveler-cache.lock";

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;

    #[test]
    fn trust_comparisons_preserve_the_missing_suffix_of_an_existing_root() {
        let root = tempfile::tempdir().unwrap();
        let suffix = Path::new("missing").join("Store");
        let expected = root.path().canonicalize().unwrap().join(&suffix);
        assert_eq!(
            resolve_for_trust_comparison(&root.path().join(&suffix)),
            expected
        );
        #[cfg(unix)]
        {
            let alias = root.path().join("alias");
            std::os::unix::fs::symlink(root.path(), &alias).unwrap();
            assert_eq!(resolve_for_trust_comparison(&alias.join(&suffix)), expected);
        }
        assert!(!expected.exists());
    }

    fn home_at(root: &str) -> LevelerHome {
        LevelerHome::from_root(PathBuf::from(root))
    }

    #[test]
    fn every_path_is_under_root_and_in_a_canonical_namespace() {
        let h = home_at("/home/u/.leveler");
        assert_eq!(
            h.config_file(),
            PathBuf::from("/home/u/.leveler/config.toml")
        );
        assert_eq!(
            h.project_state_dir("proj-abc"),
            PathBuf::from("/home/u/.leveler/state/projects/proj-abc")
        );
        assert_eq!(h.memory_dir(), PathBuf::from("/home/u/.leveler/memory"));
        assert_eq!(
            h.sockets_dir(),
            PathBuf::from("/home/u/.leveler/run/sockets")
        );
        assert_eq!(h.locks_dir(), PathBuf::from("/home/u/.leveler/run/locks"));
        assert_eq!(
            h.sandboxes_dir(),
            PathBuf::from("/home/u/.leveler/run/sandboxes")
        );
        assert_eq!(
            h.tool_cache_dir(),
            PathBuf::from("/home/u/.leveler/cache/tools")
        );
        assert_eq!(h.runtimes_dir(), PathBuf::from("/home/u/.leveler/runtimes"));
        assert_eq!(
            h.daemon_log("proj-abc"),
            PathBuf::from("/home/u/.leveler/logs/daemon/proj-abc.log")
        );
        // Every canonical entry is one of the top-level namespaces.
        for p in [
            h.config_file(),
            h.state_dir(),
            h.memory_dir(),
            h.run_dir(),
            h.cache_dir(),
            h.runtimes_dir(),
            h.logs_dir(),
        ] {
            assert!(p.starts_with(h.root()));
        }
    }

    #[test]
    fn resolve_honours_leveler_home_over_everything() {
        let env = EnvSnapshot::new(
            [
                (
                    OsString::from("LEVELER_HOME"),
                    OsString::from("/custom/home"),
                ),
                (OsString::from("HOME"), OsString::from("/home/u")),
            ],
            /*current_dir*/ PathBuf::new(),
            /*temp_dir*/ PathBuf::from("/tmp"),
        );
        assert_eq!(LevelerHome::resolve(&env).root(), Path::new("/custom/home"));
    }

    #[test]
    fn resolve_falls_back_to_home_dotleveler_then_temp() {
        let env = EnvSnapshot::new(
            [(OsString::from("HOME"), OsString::from("/home/u"))],
            /*current_dir*/ PathBuf::new(),
            /*temp_dir*/ PathBuf::from("/tmp"),
        );
        assert_eq!(
            LevelerHome::resolve(&env).root(),
            Path::new("/home/u/.leveler")
        );

        // No HOME/USERPROFILE → a workspace-external temp home, never None and
        // never the cwd.
        let bare = EnvSnapshot::new(
            [],
            /*current_dir*/ PathBuf::new(),
            /*temp_dir*/ PathBuf::from("/tmp"),
        );
        let root = LevelerHome::resolve(&bare).root().to_path_buf();
        assert_eq!(root.parent(), Some(Path::new("/tmp")));
        assert!(
            root.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("leveler-"),
            "temp fallback should be /tmp/leveler-<pid>, got {root:?}"
        );
    }

    /// The layout is lazy: asking for any path must not create it (callers
    /// create on write). A pristine root stays empty after touching every
    /// accessor.
    #[test]
    fn accessors_never_create_directories() {
        let root = std::env::temp_dir().join(format!("leveler-home-lazy-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let h = LevelerHome::from_root(&root);

        // Touch one accessor from every namespace.
        let _ = [
            h.config_file(),
            h.skills_dir(),
            h.state_dir(),
            h.memory_dir(),
            h.projects_dir(),
            h.project_state_dir("p"),
            h.run_dir(),
            h.server_lock(),
            h.sockets_dir(),
            h.locks_dir(),
            h.sandboxes_dir(),
            h.cache_dir(),
            h.tool_cache_dir(),
            h.runtimes_dir(),
            h.logs_dir(),
            h.main_log(),
            h.crash_dir(),
            h.daemon_logs_dir(),
            h.daemon_log("p"),
        ];

        assert!(
            !root.exists(),
            "resolving paths must not create the home tree"
        );
    }

    /// Architecture tripwire: home paths must be built through [`LevelerHome`],
    /// never re-derived ad hoc. These idioms are how that decays, so all are
    /// banned in workspace package source directories (the two authority files — this one and
    /// `environment.rs`, which define resolution — excepted):
    ///
    /// - `from(".leveler")` — a cwd-relative fallback that writes runtime state
    ///   into whatever directory the process launched from (the exact workspace
    ///   pollution this module exists to prevent).
    /// - `|home| home.join(` — joining a fixed sub-path onto a bare home root
    ///   instead of asking `LevelerHome` for a named accessor.
    /// - `leveler_home_dir(` — the bare snapshot resolver. Business code must
    ///   go through `LevelerHome::resolve`; the sanctioned bridge for
    ///   `Option`-returning callers is `leveler_home_dir_from(..).map(|root|
    ///   LevelerHome::from_root(root).<accessor>())`, which is not this needle.
    /// - `"tool-cache"` — the pre-canonical cache dir; the tool cache is
    ///   `LevelerHome::tool_cache_dir()` (`cache/tools`).
    ///
    /// A new home sub-path should get a `LevelerHome` accessor, not a raw join.
    #[test]
    fn no_crate_rebuilds_home_paths_by_hand() {
        let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
        let workspace = manifest
            .ancestors()
            .find(|dir| {
                dir.join("rust-toolchain.toml").is_file() && dir.join("Cargo.toml").is_file()
            })
            .expect("workspace root");
        // The path-resolution authority: these two files legitimately name the
        // raw resolver and the layout literals.
        let exempt = [
            manifest.join("src/home.rs"),
            manifest.join("src/environment.rs"),
        ];

        const BANNED: [(&str, &str); 4] = [
            (
                "from(\".leveler\")",
                "cwd-relative `.leveler` fallback — resolve via LevelerHome::resolve",
            ),
            (
                "|home| home.join(",
                "raw join onto the home root — add/use a LevelerHome accessor",
            ),
            (
                "leveler_home_dir(",
                "bare home resolver — go through LevelerHome::resolve (or the \
                 leveler_home_dir_from(..)→LevelerHome::from_root bridge)",
            ),
            (
                "\"tool-cache\"",
                "pre-canonical cache dir — use LevelerHome::tool_cache_dir()",
            ),
        ];

        let mut stack = Vec::new();
        for root in [
            "runtime",
            "capabilities",
            "domains/coding",
            "products/codeleveler",
            "tools",
        ] {
            let before = stack.len();
            for entry in std::fs::read_dir(workspace.join(root)).expect("package root readable") {
                let crate_dir = entry.expect("package directory").path();
                if crate_dir.join("Cargo.toml").is_file() && crate_dir.join("src").is_dir() {
                    stack.push(crate_dir.join("src"));
                }
            }
            assert!(stack.len() > before, "missing package sources under {root}");
        }

        let mut offenders = Vec::new();
        while let Some(dir) = stack.pop() {
            for entry in std::fs::read_dir(&dir).expect("source directory readable") {
                let path = entry.expect("source directory entry").path();
                if path.is_dir() {
                    stack.push(path);
                    continue;
                }
                if path.extension().is_none_or(|e| e != "rs") || exempt.contains(&path) {
                    continue;
                }
                let text = std::fs::read_to_string(&path).expect("source readable");
                for (needle, why) in BANNED {
                    if text.contains(needle) {
                        offenders.push(format!("{}: {needle} — {why}", path.display()));
                    }
                }
            }
        }
        assert!(
            offenders.is_empty(),
            "home paths must go through LevelerHome:\n{}",
            offenders.join("\n")
        );
    }
}
