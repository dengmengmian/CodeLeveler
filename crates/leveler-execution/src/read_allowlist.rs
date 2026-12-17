//! Host roots a read-confined command may read.
//!
//! A read-only role's `command` is the role's observation seat: it may read the
//! object the task was given (the workspace or a materialized review snapshot)
//! and the operating-system / toolchain resources needed to run ordinary
//! read-only commands (`grep`, `git log`, `go version`). It may not read other
//! workspaces, the user's home at large, or credential files.
//!
//! The lists here are an ALLOWLIST. Each backend turns them into its own
//! boundary: a seatbelt `deny default` profile with per-root read grants
//! (macOS), a mount namespace containing only these paths (Linux), or an
//! AppContainer ACL set (Windows). Adding a root here widens every read-only
//! seat, so entries stay narrow: system runtime, package managers, and
//! toolchain homes — never a home directory or a volume.
//!
//! What is deliberately absent:
//! - `$HOME` itself (only named toolchain subdirectories are granted);
//! - credential stores (`~/.ssh`, `~/.aws`, `~/.config/gcloud`, `~/.netrc`,
//!   `~/.git-credentials`, `~/.cargo/credentials.toml`, ...);
//! - other workspaces (only the task root and the task's own Git metadata).

use std::path::{Path, PathBuf};

/// Platform runtime roots that any ordinary command needs to start and run.
pub(crate) fn platform_read_roots() -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = Vec::new();
    #[cfg(target_os = "macos")]
    {
        roots.extend(
            [
                "/System",
                "/usr",
                "/bin",
                "/sbin",
                "/Applications/Xcode.app",
                "/Library/Developer",
                "/Library/Apple",
                "/Library/Frameworks",
                "/Library/Java",
                "/Library/Ruby",
                "/opt/homebrew",
                "/usr/local",
                "/private/etc",
                "/private/var/db",
                "/private/var/select",
                "/private/var/run",
                "/dev",
            ]
            .iter()
            .map(PathBuf::from),
        );
        // The developer directory may be the standalone Command Line Tools
        // rather than Xcode; it is a normal system toolchain root either way.
        roots.push(PathBuf::from("/Library/Developer/CommandLineTools"));
        // `xcrun` (which Apple's `git` shim calls) reads the accepted-license
        // record before it will run. Without this one file a read-confined
        // `git` command reports the Xcode license as unaccepted and exits 69.
        roots.push(PathBuf::from(
            "/Library/Preferences/com.apple.dt.Xcode.plist",
        ));
    }
    #[cfg(target_os = "linux")]
    {
        roots.extend(
            [
                "/usr", "/bin", "/sbin", "/lib", "/lib64", "/lib32", "/etc", "/opt", "/sys",
                "/dev", "/proc",
            ]
            .iter()
            .map(PathBuf::from),
        );
        // `/run` as a tree also contains `/run/user/<uid>`: session/agent
        // sockets a read-only seat has no business reading. Grant only the
        // name-resolution and DNS state ordinary commands need.
        for relative in ["/run/systemd/resolve", "/run/nscd", "/run/NetworkManager"] {
            roots.push(PathBuf::from(relative));
        }
    }
    #[cfg(windows)]
    {
        // Windows AppContainer reads its own system roots through the default
        // package DACL; the profile only needs the task and toolchain roots.
        let system_root = std::env::var_os("SystemRoot")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
        roots.push(system_root);
    }
    roots
}

/// Whether a PATH entry is a conventional program directory rather than a
/// broad tree. Both the named path and its canonical target must qualify, so
/// a symlink named `bin` cannot smuggle a home directory into the allowlist.
fn is_program_directory(path: &Path) -> bool {
    fn conventional(path: &Path) -> bool {
        path.file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| {
                matches!(
                    name.to_ascii_lowercase().as_str(),
                    "bin" | "sbin" | "scripts" | "shims"
                )
            })
    }
    if !conventional(path) {
        return false;
    }
    path.canonicalize()
        .is_ok_and(|canonical| conventional(&canonical))
}

/// Toolchain and source-cache roots named by the host environment.
///
/// These are read-only inputs for a confined command: the compilers and
/// runtimes already installed for this user, plus dependency caches that the
/// sandbox overlays into its private cache. Credential files that share a
/// toolchain directory are NOT granted (for example only `~/.cargo/bin`, not
/// all of `~/.cargo`).
pub(crate) fn toolchain_read_roots(environment: &leveler_core::EnvSnapshot) -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = Vec::new();
    // Compare against the resolved home: on macOS `/var` is a symlink to
    // `/private/var`, and a canonical root would otherwise not equal the
    // environment spelling.
    let home = environment
        .var_os("HOME")
        .or_else(|| environment.var_os_case_insensitive("USERPROFILE"))
        .map(PathBuf::from)
        .map(|home| home.canonicalize().unwrap_or(home));
    let push = |roots: &mut Vec<PathBuf>, path: Option<PathBuf>| {
        if let Some(path) = path.filter(|path| !path.as_os_str().is_empty()) {
            roots.push(path);
        }
    };

    // PATH entries are the predefined search order for the command; reading a
    // program on PATH is not a business-data read. Relative entries are
    // resolved against the child's cwd, which is not a boundary, so skip them.
    // A PATH entry is a PROGRAM directory, not a tree grant: a value such as
    // `$HOME`, `/`, or a symlink named `bin` that resolves to a broad
    // directory must not turn the toolchain list into a home read grant. Only
    // conventional program directories are kept, and the canonical target
    // must be one too.
    if let Some(path) = environment.var_os_case_insensitive("PATH") {
        for entry in std::env::split_paths(&path) {
            if entry.is_absolute() && is_program_directory(&entry) {
                roots.push(entry);
            }
        }
    }
    // `CARGO_HOME` and `GOPATH` are directories that hold BOTH toolchain
    // caches and, at their root, files a read-only seat must not see
    // (`credentials.toml` / `credentials` under `CARGO_HOME`, arbitrary user
    // trees under `GOPATH`). Grant the specific children, never the root.
    if let Some(cargo) = environment.var_os("CARGO_HOME").map(PathBuf::from) {
        for relative in ["bin", "registry", "git"] {
            push(&mut roots, Some(cargo.join(relative)));
        }
    }
    if let Some(gopath) = environment.var_os("GOPATH").map(PathBuf::from) {
        for relative in ["bin", "pkg/mod"] {
            push(&mut roots, Some(gopath.join(relative)));
        }
    }
    for name in [
        "RUSTUP_HOME",
        "GOROOT",
        "JAVA_HOME",
        "NVM_DIR",
        "PYENV_ROOT",
        "VOLTA_HOME",
        "PNPM_HOME",
        "BUN_INSTALL",
        "DENO_INSTALL",
        "MISE_DATA_DIR",
        "ASDF_DATA_DIR",
        "SDKMAN_DIR",
        "GOBIN",
        "CONDA_PREFIX",
    ] {
        push(&mut roots, environment.var_os(name).map(PathBuf::from));
    }
    // Named toolchain subdirectories of the home. Each is a runtime/compiler
    // install or dependency cache; none is a credential store.
    if let Some(home) = &home {
        for relative in [
            ".cargo/bin",
            ".rustup",
            ".nvm/versions",
            ".pyenv/versions",
            ".local/bin",
            ".local/lib",
            "go/bin",
            "go/pkg/mod",
            ".bun",
            ".deno",
            ".volta",
            ".sdkman/candidates",
            ".cargo/registry",
            ".cargo/git",
            ".npm/_cacache",
        ] {
            roots.push(home.join(relative));
        }
        // Git's global ignore/attributes files are configuration data, not
        // credentials. The global config files are deliberately absent: they
        // can carry an inline token (`http.extraHeader`, credential helper
        // arguments). The read-only command pins `GIT_CONFIG_GLOBAL` to an
        // empty config, so ordinary Git queries still run without reading
        // them; repository-local config stays inside the task root.
        for relative in [
            ".gitignore_global",
            ".attributes_global",
            ".config/git/ignore",
            ".config/git/attributes",
        ] {
            roots.push(home.join(relative));
        }
    }
    roots
}

/// The task's own Git metadata, when it lives outside the task root.
///
/// A primary checkout keeps `.git` inside the workspace and needs nothing here.
/// A linked worktree (and a materialized review snapshot, which is a linked
/// worktree under a temporary bare repository) stores a `gitdir:` pointer in
/// the `.git` file and keeps objects/refs in the common directory. Both are the
/// same repository as the task, so both are authorized. `objects/info/alternates`
/// is deliberately not followed: a read-only seat must not reach an object
/// store it was not given.
pub(crate) fn git_metadata_roots(workspace: &Path) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    let dot_git = workspace.join(".git");
    let Ok(metadata) = std::fs::symlink_metadata(&dot_git) else {
        return roots;
    };
    if metadata.is_dir() {
        return roots;
    }
    // A `.git` file is a plain text pointer. A symlink here is not the Git
    // linked-worktree shape, and following it would let whoever wrote the
    // workspace point the read allowlist at an unrelated directory.
    if !metadata.is_file() {
        return roots;
    }
    let Ok(text) = std::fs::read_to_string(&dot_git) else {
        return roots;
    };
    let Some(target) = text.lines().find_map(|line| line.strip_prefix("gitdir:")) else {
        return roots;
    };
    let target = target.trim();
    if target.is_empty() {
        return roots;
    }
    let target = Path::new(target);
    let git_dir = if target.is_absolute() {
        target.to_path_buf()
    } else {
        workspace.join(target)
    };
    let git_dir = git_dir.canonicalize().unwrap_or(git_dir);
    // The pointer is authority only when Git itself wrote the back-reference
    // in the worktree's admin directory: `<gitdir>/gitdir` names this
    // workspace's `.git`. A repository the task did not create (a planted
    // pointer to `~/.ssh`, another checkout, or an object store) has no such
    // file and is refused.
    let Some(workspace_git) = dot_git.canonicalize().ok() else {
        return roots;
    };
    let back_reference = std::fs::read_to_string(git_dir.join("gitdir"))
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .map(|value| {
            let path = Path::new(&value);
            if path.is_absolute() {
                path.to_path_buf()
            } else {
                git_dir.join(path)
            }
        })
        .and_then(|path| path.canonicalize().ok());
    if back_reference.as_deref() != Some(workspace_git.as_path()) {
        return roots;
    }
    // `commondir` names the shared repository the worktree borrows from. Its
    // default is the git dir itself. It is the same kind of pointer as the
    // `.git` file, so it is not followed blindly: the common dir must be the
    // git dir itself or the worktree admin directory's parent (the standard
    // `<common>/worktrees/<name>` / `<common>/modules/<name>` layout). A
    // `commondir` naming `/` or a credential store is refused with the whole
    // metadata grant (fail closed).
    let common = std::fs::read_to_string(git_dir.join("commondir"))
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .map(|value| {
            let path = Path::new(&value);
            if path.is_absolute() {
                path.to_path_buf()
            } else {
                git_dir.join(path)
            }
        })
        .and_then(|path| path.canonicalize().ok())
        .unwrap_or_else(|| git_dir.clone());
    let admin_grandparent = git_dir.parent().and_then(Path::parent);
    if common != git_dir && admin_grandparent != Some(common.as_path()) {
        return roots;
    }
    // The grandparent check alone accepts a shallow gitdir whose grandparent
    // is `/` (or another ancestor of the workspace): a writer could plant a
    // self-consistent worktree and pull the filesystem root into the allowlist.
    // A repository's common dir is never an ancestor of the worktree.
    let workspace = workspace
        .canonicalize()
        .unwrap_or_else(|_| workspace.to_path_buf());
    if common == Path::new("/") || workspace.starts_with(&common) {
        return roots;
    }
    roots.push(git_dir);
    if common != roots[0] {
        roots.push(common);
    }
    roots
}

/// The user's home as this process can reason about it.
///
/// A missing, empty, relative or unresolvable value cannot identify the
/// credential stores a read-only seat must not read. Returning `None` is the
/// fail-closed answer: callers refuse a confined spawn and grant no derived
/// root whose width would otherwise go unjudged.
pub(crate) fn resolved_home(environment: &leveler_core::EnvSnapshot) -> Option<PathBuf> {
    let raw = environment
        .var_os("HOME")
        .or_else(|| environment.var_os_case_insensitive("USERPROFILE"))?;
    let home = PathBuf::from(raw);
    if home.as_os_str().is_empty() || !home.is_absolute() {
        return None;
    }
    home.canonicalize().ok()
}

/// Whether a canonical root is too broad to be a toolchain grant: the user's
/// home (or an ancestor of it), the filesystem root, or a credential store.
/// Used for every root the host did not name as the task object, so a symlink
/// in a toolchain directory cannot widen the allowlist to the home or a
/// credential tree.
fn is_broad_or_credential(path: &Path, home: &Path) -> bool {
    if path == Path::new("/") {
        return true;
    }
    if path == home || home.starts_with(path) {
        return true;
    }
    // A root can be a credential store's parent even when no component
    // names a credential: `~/.rustup -> ~/.cargo` canonicalizes to the
    // cargo home (which holds `credentials.toml`), and a toolchain
    // variable may point at `~/.config` (which holds gcloud and Git
    // config). Reject any root that is an ancestor of a known credential
    // path, not only a root that names one.
    const HOME_CREDENTIALS: &[&str] = &[
        ".ssh",
        ".aws",
        ".gnupg",
        ".kube",
        ".docker/config.json",
        ".netrc",
        ".git-credentials",
        ".gitconfig",
        ".vault-token",
        ".cargo/credentials.toml",
        ".cargo/credentials",
        ".config/gcloud",
        ".config/git/config",
        ".config/gh/hosts.yml",
        ".config/containers/auth.json",
        ".config/heroku",
        ".config/hub",
        ".config/op",
        ".config/sops",
        ".config/age",
        ".npmrc",
        ".pypirc",
        ".password-store",
        ".local/share/keyrings",
    ];
    for relative in HOME_CREDENTIALS {
        let credential = home.join(relative);
        if credential == path || credential.starts_with(path) {
            return true;
        }
    }
    const CREDENTIAL_COMPONENTS: &[&str] = &[
        ".ssh",
        ".aws",
        ".gnupg",
        ".kube",
        ".docker",
        ".netrc",
        ".git-credentials",
        ".vault-token",
    ];
    if path.components().any(|component| {
        let std::path::Component::Normal(name) = component else {
            return false;
        };
        let name = name.to_string_lossy();
        CREDENTIAL_COMPONENTS.contains(&name.as_ref()) || name == "credentials.toml"
    }) {
        return true;
    }
    path.to_string_lossy().contains("/.config/gcloud")
}

/// Canonical, existing, deduplicated roots for one read-confined spawn.
///
/// Both the spelling the host named and its resolved path are kept when they
/// differ: Linux bind mounts have to create the path the command will spell
/// (for example `/lib`), while seatbelt matches the resolved vnode.
pub(crate) fn confined_read_roots(
    task_roots: &[PathBuf],
    extra_roots: &[PathBuf],
    environment: &leveler_core::EnvSnapshot,
) -> Vec<PathBuf> {
    collect_confined_roots(task_roots, extra_roots, environment, true)
}

/// The task-object roots for the Windows AppContainer backend: the reviewed
/// object and its Git metadata only.
///
/// The Windows read-confined seat cannot inherit the Unix host-root list by
/// granting recursive ACLs: those trees hold tens of thousands of files,
/// granting them per command is slow, and a killed command would leak an ACE
/// over the user's toolchains. System tools (PowerShell, cmd, native Git)
/// are already readable through the default package DACL; user-profile
/// toolchains are outside the Windows read-confined seat's scope.
#[cfg(windows)]
pub(crate) fn confined_object_read_roots(
    task_roots: &[PathBuf],
    git_roots: &[PathBuf],
    environment: &leveler_core::EnvSnapshot,
) -> Vec<PathBuf> {
    collect_confined_roots(task_roots, git_roots, environment, false)
}

fn collect_confined_roots(
    task_roots: &[PathBuf],
    extra_roots: &[PathBuf],
    environment: &leveler_core::EnvSnapshot,
    include_host_roots: bool,
) -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = Vec::new();
    let push = |roots: &mut Vec<PathBuf>, path: PathBuf| {
        if !path.as_os_str().is_empty() && !roots.contains(&path) {
            roots.push(path);
        }
    };
    // Compare against the resolved home: on macOS `/var` is a symlink to
    // `/private/var`, and a canonical root would otherwise not equal the
    // environment spelling. An unusable home grants no derived root below.
    let home = resolved_home(environment);
    let task_count = task_roots.len();
    let host_roots: Vec<PathBuf> = if include_host_roots {
        platform_read_roots()
            .into_iter()
            .chain(toolchain_read_roots(environment))
            .collect()
    } else {
        Vec::new()
    };
    for (index, root) in task_roots
        .iter()
        .chain(extra_roots.iter())
        .chain(host_roots.iter())
        .enumerate()
    {
        // A path that does not exist cannot be read anyway; keeping it would
        // only produce a dead rule.
        if std::fs::symlink_metadata(root).is_err() {
            continue;
        }
        let canonical = root.canonicalize().ok();
        // The task object is named by the host and stays; every other source
        // (toolchain, platform, scratch) must still resolve to a narrow root.
        if index >= task_count {
            let Some(home) = home.as_deref() else {
                // The spawn gate refuses a read-confined execution with no
                // usable home; if that proof is missing anyway, a derived
                // root's width is unknowable. Keep only the host-named task
                // object.
                continue;
            };
            if canonical
                .as_deref()
                .is_none_or(|canonical| is_broad_or_credential(canonical, home))
            {
                continue;
            }
        }
        push(&mut roots, root.clone());
        if let Some(canonical) = canonical {
            push(&mut roots, canonical);
        }
    }
    roots
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(home: &Path, extra: Vec<(String, String)>) -> leveler_core::EnvSnapshot {
        let mut vars: Vec<(std::ffi::OsString, std::ffi::OsString)> = vec![
            ("HOME".into(), home.as_os_str().to_owned()),
            ("PATH".into(), "/usr/bin:/bin".into()),
        ];
        vars.extend(extra.into_iter().map(|(k, v)| (k.into(), v.into())));
        leveler_core::EnvSnapshot::new(
            vars,
            std::env::current_dir().unwrap_or_default(),
            std::env::temp_dir(),
        )
    }

    fn env_with_path(home: &Path, path: &str) -> leveler_core::EnvSnapshot {
        let vars: Vec<(std::ffi::OsString, std::ffi::OsString)> = vec![
            ("HOME".into(), home.as_os_str().to_owned()),
            ("PATH".into(), path.into()),
        ];
        leveler_core::EnvSnapshot::new(
            vars,
            std::env::current_dir().unwrap_or_default(),
            std::env::temp_dir(),
        )
    }

    #[test]
    fn credential_stores_are_not_toolchain_roots() {
        let home = Path::new("/home/u");
        let roots = toolchain_read_roots(&env(home, Vec::new()));
        for denied in [
            "/home/u/.ssh",
            "/home/u/.aws",
            "/home/u/.netrc",
            "/home/u/.git-credentials",
            "/home/u/.cargo/credentials.toml",
        ] {
            // Not merely unequal: no granted root may be an ancestor of the
            // credential path either.
            assert!(
                !roots.iter().any(|root| Path::new(denied).starts_with(root)),
                "{denied} must not be reachable through a read root: {roots:?}"
            );
        }
        assert!(roots.contains(&PathBuf::from("/home/u/.cargo/bin")));
    }

    /// The spawn gate refuses a read-confined execution when HOME is unknown,
    /// but the allowlist is the second line of defense: a derived root whose
    /// width cannot be judged against the user's home must never be granted.
    /// Empty and relative homes are as unknown as a missing one.
    #[test]
    fn derived_read_roots_require_a_known_absolute_home() {
        let task = tempfile::tempdir().expect("task root");
        let extra = tempfile::tempdir().expect("derived root");
        for home in [None, Some(""), Some("relative/home")] {
            let mut vars: Vec<(std::ffi::OsString, std::ffi::OsString)> =
                vec![("PATH".into(), "/usr/bin:/bin".into())];
            if let Some(home) = home {
                vars.push(("HOME".into(), home.into()));
            }
            let environment = leveler_core::EnvSnapshot::new(
                vars,
                std::env::current_dir().unwrap_or_default(),
                std::env::temp_dir(),
            );
            let roots = confined_read_roots(
                &[task.path().to_path_buf()],
                &[extra.path().to_path_buf()],
                &environment,
            );
            assert!(
                roots.iter().any(|root| root == task.path()),
                "the host-named task root stays: {roots:?}"
            );
            let extra_canonical = extra.path().canonicalize().unwrap_or_default();
            assert!(
                !roots.iter().any(|root| {
                    root == extra.path()
                        || (extra_canonical != PathBuf::new() && *root == extra_canonical)
                }),
                "home {home:?} must not leave a derived root unjudged: {roots:?}"
            );
        }

        // A known absolute home keeps the ordinary derived root.
        let home = tempfile::tempdir().expect("home");
        let environment = env(home.path(), Vec::new());
        let roots = confined_read_roots(
            &[task.path().to_path_buf()],
            &[extra.path().to_path_buf()],
            &environment,
        );
        assert!(
            roots.iter().any(|root| root == extra.path()),
            "a narrow derived root is granted when the home is known: {roots:?}"
        );
    }

    /// A PATH entry is a program directory, not a tree grant. HOME, `/`, a
    /// non-program directory, and a symlink whose target is broad are refused.
    #[test]
    fn a_path_entry_must_be_a_program_directory() {
        let dir = tempfile::tempdir().expect("fixture");
        let home = dir.path().join("home");
        let home_bin = home.join(".local/bin");
        let share = home.join(".local/share");
        let tools_bin = dir.path().join("tools/bin");
        let plain = dir.path().join("tools");
        for path in [&home, &home_bin, &share, &tools_bin, &plain] {
            std::fs::create_dir_all(path).expect("fixture dir");
        }
        let path = std::env::join_paths([
            home.as_path(),
            Path::new("/"),
            share.as_path(),
            tools_bin.as_path(),
            home_bin.as_path(),
            plain.as_path(),
        ])
        .expect("PATH list");
        let roots = toolchain_read_roots(&env_with_path(&home, &path.to_string_lossy()));
        for denied in [&home, &share, &plain] {
            assert!(
                !roots.iter().any(|root| root == denied),
                "{} must not be granted through PATH: {roots:?}",
                denied.display()
            );
        }
        assert!(
            !roots.iter().any(|root| root == Path::new("/")),
            "the filesystem root must not be granted through PATH: {roots:?}"
        );
        assert!(roots.iter().any(|root| root == &home_bin), "{roots:?}");
        assert!(roots.iter().any(|root| root == &tools_bin), "{roots:?}");
    }

    /// pyenv/asdf/mise expose their tools through a `shims` directory.
    /// `/run/user/<uid>` carries session/agent sockets; the whole `/run` tree
    /// must not be a platform read root.
    #[cfg(target_os = "linux")]
    #[test]
    fn linux_platform_roots_do_not_grant_the_whole_run() {
        let roots = platform_read_roots();
        assert!(
            !roots.contains(&PathBuf::from("/run")),
            "the whole /run tree must not be granted: {roots:?}"
        );
        assert!(roots.contains(&PathBuf::from("/run/systemd/resolve")));
    }

    #[test]
    fn a_shims_directory_is_a_program_directory() {
        let dir = tempfile::tempdir().unwrap();
        let shims = dir.path().join("shims");
        std::fs::create_dir_all(&shims).unwrap();
        std::fs::write(shims.join("python"), "#!/bin/sh\n").unwrap();
        let roots = toolchain_read_roots(&env_with_path(
            Path::new("/home/u"),
            &shims.to_string_lossy(),
        ));
        assert!(
            roots.iter().any(|root| root == &shims),
            "a shims directory must be a toolchain root: {roots:?}"
        );
    }

    /// A toolchain directory that is a symlink to the user's home must not
    /// widen the allowlist to the whole home.
    #[cfg(unix)]
    #[test]
    fn a_toolchain_symlink_to_home_is_not_granted() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        let workspace = dir.path().join("workspace");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&workspace).unwrap();
        std::os::unix::fs::symlink(&home, home.join(".rustup")).unwrap();
        let roots = confined_read_roots(
            std::slice::from_ref(&workspace),
            &[],
            &env_with_path(&home, "/usr/bin:/bin"),
        );
        let home = home.canonicalize().unwrap();
        assert!(
            !roots
                .iter()
                .any(|root| root == &home || home.starts_with(root)),
            "HOME must not enter the confined roots through a toolchain symlink: {roots:?}"
        );
        assert!(roots.contains(&workspace.canonicalize().unwrap()));
    }

    /// A toolchain directory that is a symlink into a credential store must
    /// not grant that store.
    #[cfg(unix)]
    #[test]
    fn a_toolchain_symlink_to_a_credential_dir_is_not_granted() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        let workspace = dir.path().join("workspace");
        std::fs::create_dir_all(home.join(".cargo")).unwrap();
        std::fs::create_dir_all(home.join(".ssh")).unwrap();
        std::fs::create_dir_all(&workspace).unwrap();
        std::os::unix::fs::symlink(home.join(".ssh"), home.join(".cargo/bin")).unwrap();
        let roots = confined_read_roots(
            std::slice::from_ref(&workspace),
            &[],
            &env_with_path(&home, "/usr/bin:/bin"),
        );
        let ssh = home.join(".ssh").canonicalize().unwrap();
        assert!(
            !roots
                .iter()
                .any(|root| root == &ssh || ssh.starts_with(root) || root.starts_with(&ssh)),
            "a credential store must not enter the confined roots: {roots:?}"
        );
        assert!(roots.contains(&workspace.canonicalize().unwrap()));
    }

    /// A toolchain root may itself be a credential store's parent. The final
    /// review found two host layouts: `~/.rustup -> ~/.cargo` canonicalizes
    /// to the directory holding `credentials.toml`, and `MISE_DATA_DIR=~/.config`
    /// covers `~/.config/gcloud`. Filtering only the root's own components
    /// leaves both readable.
    #[cfg(unix)]
    #[test]
    fn a_toolchain_root_that_contains_a_credential_path_is_not_granted() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        let workspace = dir.path().join("workspace");
        std::fs::create_dir_all(home.join(".cargo")).unwrap();
        std::fs::create_dir_all(home.join(".config/gcloud")).unwrap();
        std::fs::create_dir_all(&workspace).unwrap();
        std::fs::write(home.join(".cargo/credentials.toml"), "token").unwrap();
        std::fs::write(
            home.join(".config/gcloud/application_default_credentials.json"),
            "{}",
        )
        .unwrap();
        std::os::unix::fs::symlink(home.join(".cargo"), home.join(".rustup")).unwrap();
        let roots = confined_read_roots(
            std::slice::from_ref(&workspace),
            &[],
            &env(
                &home,
                vec![(
                    "MISE_DATA_DIR".into(),
                    home.join(".config").to_string_lossy().into_owned(),
                )],
            ),
        );
        for denied in [home.join(".cargo"), home.join(".config")] {
            let denied = denied.canonicalize().unwrap();
            assert!(
                !roots
                    .iter()
                    .any(|root| denied == *root || denied.starts_with(root)),
                "{} must not be reachable through a parent toolchain root: {roots:?}",
                denied.display()
            );
        }
        assert!(roots.contains(&workspace.canonicalize().unwrap()));
    }

    /// Global Git config is an ordinary Git input, but it can carry an inline
    /// credential. The read seat grants the ignore/attributes files and not
    /// the config files; the command pins `GIT_CONFIG_GLOBAL` to an empty
    /// config so Git's read-only queries still run.
    #[test]
    fn global_git_config_is_not_a_read_root() {
        let roots = toolchain_read_roots(&env(Path::new("/home/u"), Vec::new()));
        for denied in ["/home/u/.gitconfig", "/home/u/.config/git/config"] {
            assert!(
                !roots.iter().any(|root| root == Path::new(denied)),
                "{denied} must not be granted to a read-only seat: {roots:?}"
            );
        }
        for granted in [
            "/home/u/.gitignore_global",
            "/home/u/.attributes_global",
            "/home/u/.config/git/ignore",
            "/home/u/.config/git/attributes",
        ] {
            assert!(
                roots.iter().any(|root| root == Path::new(granted)),
                "{granted} must stay granted: {roots:?}"
            );
        }
    }

    /// The final allowlist (after canonicalization and platform/toolchain
    /// expansion) still contains no ancestor of a credential path.
    #[test]
    fn confined_roots_never_include_a_credential_home() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        let workspace = dir.path().join("workspace");
        std::fs::create_dir_all(home.join(".ssh")).unwrap();
        std::fs::create_dir_all(home.join(".aws")).unwrap();
        std::fs::create_dir_all(&workspace).unwrap();
        std::fs::write(home.join(".ssh/id_test"), "key").unwrap();
        std::fs::write(home.join(".aws/credentials"), "secret").unwrap();
        let roots = confined_read_roots(
            std::slice::from_ref(&workspace),
            &[],
            &env_with_path(&home, "/usr/bin:/bin"),
        );
        for denied in [home.join(".ssh"), home.join(".aws"), home.clone()] {
            let denied = denied.canonicalize().unwrap();
            assert!(
                !roots.iter().any(|root| denied.starts_with(root)),
                "{} must not be reachable through the confined roots: {roots:?}",
                denied.display()
            );
        }
        assert!(
            roots.contains(&workspace.canonicalize().unwrap()),
            "the task root must stay readable"
        );
    }

    /// A custom `CARGO_HOME`/`GOPATH` is a credential-bearing directory at
    /// its root; only the toolchain children are granted.
    #[test]
    fn a_custom_cargo_home_and_gopath_grant_only_toolchain_children() {
        let home = Path::new("/home/u");
        let roots = toolchain_read_roots(&env(
            home,
            vec![
                ("CARGO_HOME".into(), "/home/u/custom-cargo".into()),
                ("GOPATH".into(), "/home/u/custom-go".into()),
            ],
        ));
        for denied in ["/home/u/custom-cargo", "/home/u/custom-go"] {
            assert!(
                !roots.iter().any(|root| root == Path::new(denied)),
                "{denied} must not be granted whole: {roots:?}"
            );
        }
        for granted in [
            "/home/u/custom-cargo/bin",
            "/home/u/custom-cargo/registry",
            "/home/u/custom-cargo/git",
            "/home/u/custom-go/bin",
            "/home/u/custom-go/pkg/mod",
        ] {
            assert!(
                roots.iter().any(|root| root == Path::new(granted)),
                "{granted} must be granted: {roots:?}"
            );
        }
    }

    #[test]
    fn a_relative_path_entry_is_not_a_boundary() {
        let dir = tempfile::tempdir().expect("fixture");
        let home = dir.path().join("home");
        let bin = dir.path().join("tools/bin");
        std::fs::create_dir_all(&home).expect("home");
        std::fs::create_dir_all(&bin).expect("bin");
        let path =
            std::env::join_paths([Path::new("relative/bin"), bin.as_path()]).expect("PATH list");
        let roots = toolchain_read_roots(&env_with_path(&home, &path.to_string_lossy()));
        assert!(roots.iter().all(|root| root.is_absolute()), "{roots:?}");
        assert!(
            !roots.iter().any(|root| root.ends_with("relative/bin")),
            "a relative PATH entry must not become a root: {roots:?}"
        );
        assert!(roots.iter().any(|root| root == &bin), "{roots:?}");
    }

    #[test]
    fn a_primary_checkout_needs_no_extra_git_root() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join(".git")).unwrap();
        assert!(git_metadata_roots(dir.path()).is_empty());
    }

    /// A `.git` pointer is host authority only when Git's own back-reference
    /// names this workspace. A planted pointer to an unrelated directory is
    /// not allowed to widen the read allowlist.
    #[test]
    fn a_git_pointer_without_a_back_reference_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let worktree = dir.path().join("tree");
        let secret = dir.path().join("secret");
        std::fs::create_dir_all(&worktree).unwrap();
        std::fs::create_dir_all(&secret).unwrap();
        std::fs::write(
            worktree.join(".git"),
            format!("gitdir: {}\n", secret.display()),
        )
        .unwrap();
        std::fs::write(secret.join("gitdir"), "/somewhere/else/.git\n").unwrap();
        assert!(
            git_metadata_roots(&worktree).is_empty(),
            "an unrelated gitdir must not be authorized"
        );
    }

    /// A `.git` symlink is not the linked-worktree shape Git writes; following
    /// it would let the workspace point reads at another directory.
    #[cfg(unix)]
    #[test]
    fn a_git_symlink_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let worktree = dir.path().join("tree");
        let secret = dir.path().join("secret");
        std::fs::create_dir_all(&worktree).unwrap();
        std::fs::create_dir_all(&secret).unwrap();
        std::os::unix::fs::symlink(&secret, worktree.join(".git")).unwrap();
        assert!(git_metadata_roots(&worktree).is_empty());
    }

    /// `commondir` is a pointer like `.git`; a self-consistent worktree that
    /// points its common dir at an unrelated tree is refused.
    /// A shallow gitdir can make `/` (or another ancestor of the workspace)
    /// the "grandparent"; the self-consistency checks alone would accept it.
    #[cfg(unix)]
    #[test]
    fn a_shallow_gitdir_cannot_grant_a_workspace_ancestor() {
        let dir = tempfile::tempdir().unwrap();
        let worktree = dir.path().join("tree");
        std::fs::create_dir_all(&worktree).unwrap();
        // A top-level temporary directory: /tmp/<name> canonicalizes under
        // /private/tmp on macOS, whose parent is an ancestor of the workspace.
        let shallow =
            std::env::temp_dir().join(format!("leveler-shallow-gitdir-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&shallow);
        std::fs::create_dir_all(&shallow).unwrap();
        std::fs::write(
            worktree.join(".git"),
            format!("gitdir: {}\n", shallow.display()),
        )
        .unwrap();
        std::fs::write(
            shallow.join("gitdir"),
            format!("{}\n", worktree.join(".git").display()),
        )
        .unwrap();
        std::fs::write(shallow.join("commondir"), "../..\n").unwrap();
        let roots = git_metadata_roots(&worktree);
        let _ = std::fs::remove_dir_all(&shallow);
        assert!(
            roots.is_empty(),
            "a common dir that is an ancestor of the workspace must be refused: {roots:?}"
        );
    }

    #[test]
    fn a_commondir_outside_the_admin_tree_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let common = dir.path().join("repo.git");
        let worktree = dir.path().join("tree");
        std::fs::create_dir_all(common.join("worktrees/tree")).unwrap();
        std::fs::create_dir_all(&worktree).unwrap();
        std::fs::write(
            worktree.join(".git"),
            format!("gitdir: {}\n", common.join("worktrees/tree").display()),
        )
        .unwrap();
        std::fs::write(
            common.join("worktrees/tree/gitdir"),
            format!("{}\n", worktree.join(".git").display()),
        )
        .unwrap();
        std::fs::write(common.join("worktrees/tree/commondir"), "/\n").unwrap();
        assert!(
            git_metadata_roots(&worktree).is_empty(),
            "a commondir outside the worktree admin tree must not be authorized"
        );
    }

    /// The admin-parent check is a separate refusal from the `/` and
    /// workspace-ancestor checks. Cover it with a commondir that is neither
    /// the root nor an ancestor of the worktree.
    #[test]
    fn a_commondir_beside_the_admin_tree_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let common = dir.path().join("repo.git");
        let other = dir.path().join("other");
        let worktree = dir.path().join("tree");
        std::fs::create_dir_all(common.join("worktrees/tree")).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        std::fs::create_dir_all(&worktree).unwrap();
        std::fs::write(
            worktree.join(".git"),
            format!("gitdir: {}\n", common.join("worktrees/tree").display()),
        )
        .unwrap();
        std::fs::write(
            common.join("worktrees/tree/gitdir"),
            format!("{}\n", worktree.join(".git").display()),
        )
        .unwrap();
        std::fs::write(common.join("worktrees/tree/commondir"), "../../../other\n").unwrap();
        assert!(
            git_metadata_roots(&worktree).is_empty(),
            "a commondir that is not the admin parent must not be authorized"
        );
    }

    #[test]
    fn a_linked_worktree_authorizes_its_gitdir_and_common_dir() {
        let dir = tempfile::tempdir().unwrap();
        let common = dir.path().join("repo.git");
        let worktree = dir.path().join("tree");
        std::fs::create_dir_all(common.join("worktrees/tree")).unwrap();
        std::fs::create_dir_all(&worktree).unwrap();
        std::fs::write(common.join("worktrees/tree/commondir"), "../..\n").unwrap();
        std::fs::write(
            worktree.join(".git"),
            format!("gitdir: {}\n", common.join("worktrees/tree").display()),
        )
        .unwrap();
        // Git writes this back-reference when it registers the worktree.
        std::fs::write(
            common.join("worktrees/tree/gitdir"),
            format!("{}\n", worktree.join(".git").display()),
        )
        .unwrap();
        let roots = git_metadata_roots(&worktree);
        assert!(roots.contains(&common.join("worktrees/tree").canonicalize().unwrap()));
        assert!(roots.contains(&common.canonicalize().unwrap()));
    }
}
