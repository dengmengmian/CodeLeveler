//! Host-side cache and scratch preparation for sandboxed commands.
//!
//! A confined command may not write to the host's toolchain caches, but
//! rebuilding every dependency per command is prohibitively slow. This module
//! builds the private, workspace-external replacement: a per-command scratch
//! directory plus a per-workspace tool cache under Leveler's own home, with
//! read-only overlays onto the host caches where that is safe.
//!
//! Every confining host uses it: the private scratch and per-workspace tool
//! cache are the same idea on macOS, Linux and Windows.
//!
//! Entry points: [`prepare_sandbox_paths`] builds the [`SandboxPaths`] handed
//! to a child, and [`apply_sandbox_environment`] redirects that child's
//! toolchain environment variables at spawn time.

use std::path::{Component, Path, PathBuf};

use sha2::{Digest, Sha256};
use tokio::process::Command;

/// Isolated writable paths for a confined command. Temporary files are unique
/// per command, while build caches persist per workspace under Leveler's own
/// home so common builds do not repeatedly download dependencies.
pub(crate) struct SandboxPaths {
    scratch: tempfile::TempDir,
    tool_cache: PathBuf,
    cargo_home: PathBuf,
    /// Wrapper environment variables to blank out for children, because the
    /// wrapper Cargo would actually pick here is a known compilation cache.
    /// Cleaning the copied host config is not enough on its own: Cargo also
    /// reads every ancestor `.cargo/config.toml` above the workspace, and the
    /// environment outranks all of them — so the decision is made against the
    /// EFFECTIVE configuration and applied where it cannot be undone.
    wrapper_env_overrides: Vec<&'static str>,
    go_mod_cache: PathBuf,
    npm_cache: PathBuf,
    cache_write_roots: Vec<PathBuf>,
    /// Host cache trees this command reads through a read-only overlay (Cargo
    /// registry sources, npm content cache, the Go module cache). A
    /// read-confined command must be able to read them; they are dependency
    /// sources, not credentials.
    host_read_roots: Vec<PathBuf>,
    /// OS lease on `<scratch>.lock`, held for this scratch's lifetime. Its Drop
    /// removes the lock file; the flock releases when the file handle drops
    /// (including on crash, where the reaper reclaims the orphan). Kept last so
    /// it drops after `scratch`.
    _lease: SandboxLeaseGuard,
    /// Shared advisory lease on this workspace's tool cache, held for the whole
    /// command. The storage-hygiene GC takes the exclusive lock before removing
    /// an entry, so a cache a live command is using is never reclaimed.
    _tool_cache_lease: ToolCacheLeaseGuard,
}

/// Shared advisory lock on a workspace's tool-cache entry.
///
/// Shared rather than exclusive: several commands in the same workspace may
/// reuse the cache concurrently, and their shared locks must not conflict. The
/// GC's exclusive lock is what they block.
struct ToolCacheLeaseGuard {
    _lock: std::fs::File,
}

fn acquire_tool_cache_lease(tool_cache_dir: &Path) -> std::io::Result<ToolCacheLeaseGuard> {
    let lock_path = tool_cache_dir.join(leveler_core::TOOL_CACHE_LOCK_FILE);
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(&lock_path)?;
    fs2::FileExt::lock_shared(&lock)?;
    Ok(ToolCacheLeaseGuard { _lock: lock })
}

/// Record that this workspace's cache was just used. The marker's mtime is the
/// last-used signal the GC orders by; best-effort, never fatal.
fn touch_tool_cache_last_used(tool_cache_dir: &Path) {
    let _ = std::fs::write(
        tool_cache_dir.join(leveler_core::TOOL_CACHE_LAST_USED_FILE),
        b"",
    );
}

/// RAII guard tying a per-command scratch dir to an exclusive advisory lock on
/// its sidecar `<name>.lock`. A live command holds the lock for its whole
/// lifetime; the reaper treats a lock it can acquire as proof the owner died.
struct SandboxLeaseGuard {
    lock_path: PathBuf,
    _lock: std::fs::File,
}

impl Drop for SandboxLeaseGuard {
    fn drop(&mut self) {
        // Graceful path: remove the sidecar lock file. The flock is released
        // when `_lock` drops right after. (On a crash this Drop never runs, so
        // the lock file lingers and the reaper reclaims it.)
        let _ = std::fs::remove_file(&self.lock_path);
    }
}

/// Acquire an exclusive lease for a freshly-created scratch dir: open (create)
/// `<scratch>.lock` beside it and flock it. The lock is brand-new and
/// uncontended, so this never blocks; a failure is surfaced rather than
/// silently proceeding lockless.
fn acquire_sandbox_lease(scratch_dir: &Path) -> std::io::Result<SandboxLeaseGuard> {
    let lock_path = scratch_dir.with_extension("lock");
    // Locked under a name the reaper ignores, then renamed into place: a
    // reaper in another process that finds `<name>.lock` always finds it
    // held. Opened and locked at its final name, there was a moment it was
    // not, and that reaper reclaimed the scratch about to be used.
    let staged = scratch_dir.with_extension("lock-staged");
    let lock = std::fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&staged)?;
    let locked =
        fs2::FileExt::try_lock_exclusive(&lock).and_then(|()| std::fs::rename(&staged, &lock_path));
    if let Err(error) = locked {
        let _ = std::fs::remove_file(&staged);
        return Err(error);
    }
    Ok(SandboxLeaseGuard {
        lock_path,
        _lock: lock,
    })
}

/// Reclaim crash-orphaned scratch dirs under `sandboxes_root`: for each
/// `<name>.lock` whose flock we can acquire, the owner is gone, so remove its
/// `<name>` tree and the lock. Fail-closed — a lock we cannot open or acquire
/// (owner alive), or any I/O hiccup, leaves the entry untouched. Opportunistic:
/// the caller runs it once per process, never on a timer.
fn reap_orphaned_sandboxes(sandboxes_root: &Path) {
    let Ok(entries) = std::fs::read_dir(sandboxes_root) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let Some(stem) = name.strip_suffix(".lock") else {
            continue;
        };
        let Ok(lock) = std::fs::OpenOptions::new().write(true).open(&path) else {
            continue;
        };
        if fs2::FileExt::try_lock_exclusive(&lock).is_err() {
            // Owner still holds the lease — leave everything alone.
            continue;
        }
        let _ = std::fs::remove_dir_all(sandboxes_root.join(stem));
        let _ = fs2::FileExt::unlock(&lock);
        drop(lock);
        let _ = std::fs::remove_file(&path);
    }
}

impl SandboxPaths {
    pub(crate) fn scratch_path(&self) -> &Path {
        self.scratch.path()
    }

    /// The CodeLeveler runtime root a confined child resolves its home from.
    ///
    /// A confined program that is CodeLeveler — or a project's test suite that
    /// drives CodeLeveler's own code, which is what a self-dogfood run does —
    /// writes runtime state under its home: advisory edit locks, the state
    /// database, the daemon socket. The sandbox's writable roots are the
    /// workspace, this scratch and the tool caches, so the user's real home is
    /// deliberately not writable; a child that insists on it fails with EPERM
    /// rather than being handed real state. Redirecting `LEVELER_HOME` points
    /// that child at an isolated root inside the scratch: the same rule this
    /// module already applies to `TMPDIR`, `CARGO_HOME`, `XDG_CACHE_HOME` and
    /// the rest — private state lives inside the roots the child may write.
    ///
    /// Every CodeLeveler runtime path derives from this one root (see
    /// `leveler_core::LevelerHome`), so locks, database and control files are
    /// isolated together and cannot end up split across two homes.
    pub(crate) fn leveler_home(&self) -> PathBuf {
        self.scratch.path().join("leveler-home")
    }

    pub(crate) fn tool_cache_path(&self) -> &Path {
        &self.tool_cache
    }

    pub(crate) fn cache_write_roots(&self) -> &[PathBuf] {
        &self.cache_write_roots
    }

    /// Host cache trees this command reads through an overlay.
    pub(crate) fn host_read_roots(&self) -> &[PathBuf] {
        &self.host_read_roots
    }

    /// Hand the scratch to a longer-lived owner (a backgrounded command) as an
    /// owned unit that carries BOTH the `TempDir` and its lease, so the OS lock
    /// stays held for exactly as long as the scratch exists. Returning a naked
    /// `TempDir` used to drop the lease here, orphaning the still-live scratch.
    pub(crate) fn into_scratch(self) -> SandboxScratch {
        SandboxScratch {
            dir: self.scratch,
            _lease: Some(self._lease),
            #[cfg(windows)]
            _write_roots: None,
        }
    }
}

/// An owned, leased scratch directory whose OS lock is bound to the scratch's
/// actual lifetime — held while a backgrounded command runs, released (and the
/// dir removed) only when this is dropped. Field order matters: `dir` drops
/// first (removes the scratch tree), then `_lease` (removes the sidecar lock),
/// then the Windows write-root labels the command ran under.
pub(crate) struct SandboxScratch {
    dir: tempfile::TempDir,
    _lease: Option<SandboxLeaseGuard>,
    #[cfg(windows)]
    _write_roots: Option<crate::windows_confine::WriteRootLease>,
}

impl SandboxScratch {
    /// Carry this command's Low integrity labels for as long as the scratch —
    /// a backgrounded command must stay able to write where it was authorized.
    #[cfg(windows)]
    pub(crate) fn hold_write_roots(
        &mut self,
        write_roots: Option<crate::windows_confine::WriteRootLease>,
    ) {
        self._write_roots = write_roots;
    }

    /// The scratch path (for symmetry with `SandboxPaths::scratch_path`).
    #[allow(dead_code)]
    pub(crate) fn path(&self) -> &Path {
        self.dir.path()
    }

    /// Test-only: wrap a bare `TempDir` with no lease.
    #[cfg(test)]
    pub(crate) fn unleased(dir: tempfile::TempDir) -> Self {
        Self {
            dir,
            _lease: None,
            #[cfg(windows)]
            _write_roots: None,
        }
    }
}

/// Open/create one real child directory relative to an already-open capability.
/// Poisoned links/files are removed through the parent handle without following
/// them. Returning the child handle closes the check/use race for later steps.
fn ensure_real_private_child(
    parent: &cap_std::fs::Dir,
    parent_path: &Path,
    name: &std::ffi::OsStr,
) -> std::io::Result<(cap_std::fs::Dir, PathBuf)> {
    // Another Leveler process may be initializing or repairing the same
    // per-workspace cache concurrently. Retry a bounded number of times while
    // always resolving the final entry without following links.
    for _ in 0..16 {
        match parent.symlink_metadata(name) {
            Ok(metadata) if metadata.is_dir() && !metadata.file_type().is_symlink() => {
                match parent.open_dir(name) {
                    Ok(child) => return Ok((child, parent_path.join(name))),
                    Err(error)
                        if matches!(
                            error.kind(),
                            std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                        ) =>
                    {
                        continue;
                    }
                    Err(error) => return Err(error),
                }
            }
            Ok(_) => {
                if let Err(error) = parent.remove_file(name) {
                    match parent.symlink_metadata(name) {
                        Ok(metadata) if metadata.is_dir() && !metadata.file_type().is_symlink() => {
                            continue;
                        }
                        Err(current) if current.kind() == std::io::ErrorKind::NotFound => {
                            continue;
                        }
                        _ if error.kind() == std::io::ErrorKind::NotFound => continue,
                        _ => return Err(error),
                    }
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                if let Err(error) = parent.create_dir(name)
                    && error.kind() != std::io::ErrorKind::AlreadyExists
                {
                    return Err(error);
                }
            }
            Err(error) => return Err(error),
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::WouldBlock,
        format!(
            "private cache entry {} changed repeatedly during initialization",
            parent_path.join(name).display()
        ),
    ))
}

fn ensure_real_private_chain(
    base: &cap_std::fs::Dir,
    base_path: &Path,
    relative: &Path,
) -> std::io::Result<PathBuf> {
    ensure_real_private_chain_handle(base, base_path, relative).map(|(_, path)| path)
}

/// Like [`ensure_real_private_chain`] but also returns the open handle for the
/// leaf, so a caller can keep creating children under it without reopening the
/// ambient path (which would reintroduce the symlink race the handle closes).
fn ensure_real_private_chain_handle(
    base: &cap_std::fs::Dir,
    base_path: &Path,
    relative: &Path,
) -> std::io::Result<(cap_std::fs::Dir, PathBuf)> {
    let mut current = base.try_clone()?;
    let mut current_path = base_path.to_path_buf();
    for component in relative.components() {
        let Component::Normal(name) = component else {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "private cache path must contain only normal components",
            ));
        };
        (current, current_path) = ensure_real_private_child(&current, &current_path, name)?;
    }
    Ok((current, current_path))
}

fn canonicalize_allow_missing(path: &Path) -> std::io::Result<PathBuf> {
    let mut existing = path;
    let mut suffix = Vec::new();
    while !existing.exists() {
        let Some(name) = existing.file_name() else {
            return Err(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("no existing ancestor for {}", path.display()),
            ));
        };
        suffix.push(name.to_os_string());
        existing = existing.parent().ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::NotFound, "cache path has no parent")
        })?;
    }
    let mut resolved = existing.canonicalize()?;
    for name in suffix.into_iter().rev() {
        resolved.push(name);
    }
    Ok(resolved)
}

fn open_cache_owner_outside_workspace(
    candidate: &Path,
    workspace: &Path,
) -> std::io::Result<(cap_std::fs::Dir, PathBuf)> {
    let resolved = canonicalize_allow_missing(candidate)?;
    if resolved.starts_with(workspace) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "leveler home directory is inside the writable workspace",
        ));
    }
    if std::fs::symlink_metadata(candidate).is_ok_and(|metadata| metadata.file_type().is_symlink())
    {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "leveler home directory must not be a symlink",
        ));
    }
    std::fs::create_dir_all(candidate)?;
    let candidate = candidate.canonicalize()?;
    if candidate.starts_with(workspace) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "leveler home resolved inside the writable workspace",
        ));
    }
    let dir = cap_std::fs::Dir::open_ambient_dir(&candidate, cap_std::ambient_authority())?;
    Ok((dir, candidate))
}

/// The portion of a canonical `LevelerHome` sub-path below the home root — the
/// bytes to recreate under the (canonicalized) owner handle. Errors rather than
/// guessing if the accessor ever returns something not under the root.
fn relative_under_home(root: &Path, full: &Path) -> std::io::Result<PathBuf> {
    full.strip_prefix(root).map(Path::to_path_buf).map_err(|_| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!(
                "LevelerHome path {} is not under its root {}",
                full.display(),
                root.display()
            ),
        )
    })
}

pub(crate) fn prepare_sandbox_paths(
    environment: &leveler_core::EnvSnapshot,
    workspace: &Path,
    read_host_caches: bool,
    verification: bool,
) -> std::io::Result<SandboxPaths> {
    let workspace_raw = workspace;
    let workspace = workspace
        .canonicalize()
        .unwrap_or_else(|_| workspace.to_path_buf());

    // The sandbox scratch and the tool cache both live under the single
    // canonical `LevelerHome` — never a second `.cache/codeleveler-private`
    // namespace, and never a bare `<home>/tool-cache`. The home must resolve
    // outside the writable workspace; if it cannot (e.g. LEVELER_HOME points
    // inside the repo), that is a hard error, not a reason to invent another
    // location. `open_cache_owner_outside_workspace` performs that check and
    // hands back a capability for the validated home root; every sub-path is
    // then created through the same race-safe capability chain.
    let home = leveler_core::LevelerHome::resolve(environment);
    // A home reachable only *through* the agent-writable workspace — e.g. via a
    // planted symlink whose target sits elsewhere — is untrusted even though it
    // canonicalizes outside. Reject on the raw path, before any filesystem call
    // resolves the symlink and hides the traversal.
    if home.root().starts_with(workspace_raw) || home.root().starts_with(&workspace) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "leveler home resolves through the writable workspace",
        ));
    }
    let (owner, owner_path) = open_cache_owner_outside_workspace(home.root(), &workspace)?;
    // The canonical sub-paths come from `LevelerHome`, not from literals here,
    // so the layout lives in exactly one place. They are relative to the home
    // root; create them under the (canonicalized) owner handle.
    let sandboxes_rel = relative_under_home(home.root(), &home.sandboxes_dir())?;
    let tool_cache_rel = relative_under_home(home.root(), &home.tool_cache_dir())?;

    // Scratch dirs live under `run/sandboxes/`. Reap crash-orphans once per
    // process — opportunistically, before creating this command's dir.
    let sandboxes_root = ensure_real_private_chain(&owner, &owner_path, &sandboxes_rel)?;
    static REAP_ONCE: std::sync::Once = std::sync::Once::new();
    REAP_ONCE.call_once(|| reap_orphaned_sandboxes(&sandboxes_root));
    let scratch = tempfile::Builder::new()
        .prefix("codeleveler-sandbox-")
        .tempdir_in(&sandboxes_root)?;
    let lease = acquire_sandbox_lease(scratch.path())?;

    // Tool cache: `<home>/cache/tools/<workspace-hash>/`.
    let (cache_base_dir, cache_base) =
        ensure_real_private_chain_handle(&owner, &owner_path, &tool_cache_rel)?;
    let digest = Sha256::digest(workspace.as_os_str().as_encoded_bytes());
    let workspace_key = digest
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    let (tool_cache_dir, tool_cache) =
        ensure_real_private_child(&cache_base_dir, &cache_base, workspace_key.as_ref())?;

    #[cfg(unix)]
    for directory in [&cache_base, &tool_cache] {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(directory, std::fs::Permissions::from_mode(0o700))?;
    }
    // Mark this entry used and hold a shared lease for the whole command. The GC
    // reads the marker to order candidates and takes the exclusive form of the
    // lease to prove nobody is using an entry before reclaiming it.
    touch_tool_cache_last_used(&tool_cache);
    let tool_cache_lease = acquire_tool_cache_lease(&tool_cache)?;

    std::fs::create_dir(scratch.path().join("tmp"))?;
    // The confined child's CodeLeveler runtime root, created here so
    // `LEVELER_HOME` always names a directory that already exists.
    std::fs::create_dir(scratch.path().join("leveler-home"))?;
    let mut cache_write_roots = Vec::new();
    for relative in [
        "cargo/registry",
        "cargo/git",
        "go/build",
        "go/mod",
        "go/path",
        "npm",
        "yarn",
        "pnpm",
        "pip",
        "uv",
        "xdg-cache",
    ] {
        cache_write_roots.push(ensure_real_private_chain(
            &tool_cache_dir,
            &tool_cache,
            Path::new(relative),
        )?);
    }
    // A verification check writes its build output and its input receipt
    // here. Granted to verification checks only: another confined command must
    // not be able to plant artifacts a later check would read as its own.
    if verification {
        for name in [
            crate::command::verify_source::VERIFY_TARGET,
            crate::command::verify_source::VERIFY_STATE,
        ] {
            cache_write_roots.push(ensure_real_private_chain(
                &tool_cache_dir,
                &tool_cache,
                Path::new(name),
            )?);
        }
    }
    let cargo_home = prepare_cargo_home(
        environment,
        &tool_cache_dir,
        &cache_base,
        &tool_cache,
        &workspace,
        read_host_caches,
    )?;
    // Cargo keeps its package lock in its home, so the child writes there; as
    // a cache root the directory itself cannot be replaced.
    #[cfg(not(windows))]
    cache_write_roots.push(cargo_home.clone());
    let wrapper_env_overrides = wrapper_env_overrides(
        environment,
        &workspace,
        host_cargo_home(environment, &workspace, Some(&cache_base)).as_deref(),
    );
    let go_mod_cache = if read_host_caches {
        host_go_mod_cache(environment, &workspace).unwrap_or_else(|| tool_cache.join("go/mod"))
    } else {
        tool_cache.join("go/mod")
    };
    let npm_cache = prepare_npm_cache(
        environment,
        &scratch,
        &tool_cache,
        &workspace,
        read_host_caches,
    )?;
    // Host dependency caches the private overlays link to. Only include trees
    // that will actually be read: registry sources and content caches, never a
    // Cargo home's credential files.
    let mut host_read_roots = Vec::new();
    if read_host_caches {
        if let Some(host) = host_cargo_home(environment, &workspace, Some(&cache_base)) {
            for name in ["registry", "git"] {
                let path = host.join(name);
                if path.exists() && !path.starts_with(&workspace) {
                    host_read_roots.push(path);
                }
            }
        }
        if let Some(host) = host_npm_cache(environment, &workspace) {
            let path = host.join("_cacache");
            if path.exists() && !path.starts_with(&workspace) {
                host_read_roots.push(path);
            }
        }
        if go_mod_cache.starts_with(&workspace) {
            // A module cache inside the workspace is already part of the task
            // root; nothing extra to authorize.
        } else if go_mod_cache.exists() && !go_mod_cache.starts_with(&tool_cache) {
            host_read_roots.push(go_mod_cache.clone());
        }
    }
    Ok(SandboxPaths {
        scratch,
        tool_cache,
        cargo_home,
        wrapper_env_overrides,
        go_mod_cache,
        npm_cache,
        cache_write_roots,
        host_read_roots,
        _lease: lease,
        _tool_cache_lease: tool_cache_lease,
    })
}

fn stable_host_directory(path: PathBuf, workspace: &Path) -> Option<PathBuf> {
    let entry = path.parent()?.canonicalize().ok()?.join(path.file_name()?);
    if entry.starts_with(workspace) {
        return None;
    }
    let metadata = std::fs::symlink_metadata(&path).ok()?;
    if !metadata.is_dir() || metadata.file_type().is_symlink() {
        return None;
    }
    path.canonicalize()
        .ok()
        .filter(|path| !path.starts_with(workspace))
}

fn host_cargo_home(
    environment: &leveler_core::EnvSnapshot,
    workspace: &Path,
    private_cache_base: Option<&Path>,
) -> Option<PathBuf> {
    environment
        .var_os("CARGO_HOME")
        .map(PathBuf::from)
        .or_else(|| {
            environment
                .var_os("HOME")
                .map(|home| PathBuf::from(home).join(".cargo"))
        })
        .and_then(|path| stable_host_directory(path, workspace))
        // A caller can configure CARGO_HOME arbitrarily. Never import config or
        // dependency sources from the same subtree that confined children can
        // write through Leveler's private cache mounts.
        .filter(|path| private_cache_base.is_none_or(|cache| !path.starts_with(cache)))
}

fn host_go_mod_cache(environment: &leveler_core::EnvSnapshot, workspace: &Path) -> Option<PathBuf> {
    environment
        .var_os("GOMODCACHE")
        .map(PathBuf::from)
        .or_else(|| {
            environment
                .paths("GOPATH")
                .into_iter()
                .next()
                .map(|path| path.join("pkg/mod"))
        })
        .or_else(|| {
            environment
                .var_os("HOME")
                .map(|home| PathBuf::from(home).join("go/pkg/mod"))
        })
        .and_then(|path| stable_host_directory(path, workspace))
}

fn host_npm_cache(environment: &leveler_core::EnvSnapshot, workspace: &Path) -> Option<PathBuf> {
    environment
        .var_os("npm_config_cache")
        .map(PathBuf::from)
        .or_else(|| {
            environment
                .var_os("HOME")
                .map(|home| PathBuf::from(home).join(".npm"))
        })
        .and_then(|path| stable_host_directory(path, workspace))
}

/// Replace one entry relative to a stable directory capability with a symlink.
/// Removal is no-follow and capability-relative, so a poisoned destination can
/// never redirect host initialization outside this directory.
fn replace_with_readonly_link(
    directory: &cap_std::fs::Dir,
    source: &Path,
    destination: &str,
) -> std::io::Result<()> {
    // Windows never reaches here: an unprivileged process cannot create a
    // symlink, so the callers return their persistent private cache first.
    #[cfg(windows)]
    {
        let _ = (directory, source, destination);
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "read-only cache overlays need a symlink Windows will not grant",
        ))
    }
    #[cfg(unix)]
    {
        let source = source.canonicalize()?;
        match directory.symlink_metadata(destination) {
            // Already the link it should be: leave it, a running Cargo may be
            // reading through it.
            Ok(metadata)
                if metadata.file_type().is_symlink()
                    && directory
                        .read_link_contents(destination)
                        .is_ok_and(|target| target == source) =>
            {
                Ok(())
            }
            Ok(metadata) if metadata.is_dir() && !metadata.file_type().is_symlink() => {
                directory.remove_dir_all(destination)?;
                directory.symlink_contents(source, destination)
            }
            // A link or file is replaced in one step.
            Ok(_) => {
                let staged = staged_name(destination);
                remove_entry(directory, &staged)?;
                directory.symlink_contents(source, &staged)?;
                directory.rename(&staged, directory, destination)
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                directory.symlink_contents(source, destination)
            }
            Err(error) => Err(error),
        }
    }
}

/// Rustc wrappers that are purely compilation CACHES: they hash the
/// invocation, serve a stored artifact when it matches, and otherwise exec the
/// real rustc. Dropping one changes build SPEED, never build OUTPUT — which is
/// why these, and only these, may be neutralized when the host's Cargo
/// configuration is inherited into the sandbox.
///
/// Any other wrapper is left exactly as the user configured it: a wrapper can
/// carry real semantics (instrumentation, cross-compilation, a custom
/// compiler), and silently removing one would change what the build means.
const CACHE_ONLY_RUSTC_WRAPPERS: &[&str] = &["sccache", "cachepot"];

/// Whether a `rustc-wrapper` value names one of the known cache-only wrappers,
/// whether it was written as a bare command or an absolute path.
fn is_cache_only_wrapper(value: &str) -> bool {
    // A config is portable text: it may name the wrapper bare, or by a path
    // written with either separator regardless of the host we parse it on.
    let stem = value
        .trim()
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("")
        .trim_end_matches(".exe")
        .to_ascii_lowercase();
    CACHE_ONLY_RUSTC_WRAPPERS.contains(&stem.as_str())
}

/// The two Cargo settings that can put a program in front of rustc, and the
/// environment variables that override each, in Cargo's precedence order: the
/// dedicated `RUSTC_*` variable first, then the generic `CARGO_BUILD_*` form
/// of the same config key. Both are environment configuration, so both outrank
/// every `.cargo/config.toml`; a sandbox that only looked at the dedicated
/// names would let `CARGO_BUILD_RUSTC_WRAPPER=sccache` through while claiming
/// it made the decision against the EFFECTIVE configuration.
const RUSTC_WRAPPER_KEYS: &[(&str, &[&str])] = &[
    (
        "rustc-wrapper",
        &["RUSTC_WRAPPER", "CARGO_BUILD_RUSTC_WRAPPER"],
    ),
    (
        "rustc-workspace-wrapper",
        &[
            "RUSTC_WORKSPACE_WRAPPER",
            "CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER",
        ],
    ),
];

/// Read `build.<key>` out of one Cargo config file. A deliberately small
/// reader: this needs two scalars, not a config system.
fn wrapper_in_config(text: &str, key: &str) -> Option<String> {
    let mut in_build = false;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('#') {
            continue;
        }
        if let Some(header) = line.strip_prefix('[') {
            in_build = header.trim_end_matches(']').trim() == "build";
            continue;
        }
        if !in_build {
            continue;
        }
        if let Some((name, value)) = line.split_once('=')
            && name.trim() == key
        {
            let value = value.trim().trim_matches(['"', '\'']).trim();
            return (!value.is_empty()).then(|| value.to_string());
        }
    }
    None
}

/// The wrapper Cargo would actually use for a build in `workspace`.
///
/// Cargo's precedence, narrowed to this one setting: the environment wins,
/// then the nearest `.cargo/config(.toml)` walking up from the working
/// directory, and `$CARGO_HOME`'s config last. Nearest wins matters — an
/// outer directory naming a cache says nothing if a closer one replaces it
/// with a wrapper that carries real build semantics.
fn effective_rustc_wrapper(
    environment: &leveler_core::EnvSnapshot,
    workspace: &Path,
    cargo_home: Option<&Path>,
    key: &str,
    env_names: &[&str],
) -> Option<String> {
    for env_name in env_names {
        if let Some(value) = environment.var_os(env_name) {
            let value = value.to_string_lossy().trim().to_string();
            if !value.is_empty() {
                return Some(value);
            }
        }
    }
    let config_dirs = workspace
        .ancestors()
        .map(|dir| dir.join(".cargo"))
        .chain(cargo_home.map(Path::to_path_buf));
    for dir in config_dirs {
        for name in ["config.toml", "config"] {
            if let Ok(text) = std::fs::read_to_string(dir.join(name))
                && let Some(value) = wrapper_in_config(&text, key)
            {
                return Some(value);
            }
        }
    }
    None
}

/// The wrapper environment variables this sandbox must blank out: the ones
/// whose EFFECTIVE value is a known compilation cache. An unknown wrapper is
/// never overridden, whatever an outer directory happens to say.
fn wrapper_env_overrides(
    environment: &leveler_core::EnvSnapshot,
    workspace: &Path,
    cargo_home: Option<&Path>,
) -> Vec<&'static str> {
    let mut overrides = Vec::new();
    for (key, env_names) in RUSTC_WRAPPER_KEYS {
        if effective_rustc_wrapper(environment, workspace, cargo_home, key, env_names)
            .is_some_and(|value| is_cache_only_wrapper(&value))
        {
            // The effective value is a cache, so every non-empty name here is
            // either that cache or shadowed by it. Blanking the shadowed name
            // changes nothing; blanking the winner is the point.
            overrides.extend(env_names.iter().copied());
        }
    }
    overrides
}

/// Neutralize inherited cache-only rustc wrappers in a Cargo config.
///
/// A wrapper the host configured globally is a daemon with its own runtime
/// state. Inside the sandbox it is handed a per-command temp root that is
/// reclaimed the moment the command ends, while the daemon it spawned lives
/// on — so a later compilation asks a surviving server to write under a
/// directory that no longer exists and the build fails for a reason that has
/// nothing to do with the code. A verification gate must never fail that way,
/// so the inherited setting is removed explicitly, with the reason left in
/// place, rather than imported and left to break.
fn neutralize_cache_only_wrappers(config: &str) -> String {
    let mut out = String::with_capacity(config.len());
    for line in config.split_inclusive('\n') {
        let trimmed = line.trim_start();
        let key_end = trimmed.find('=');
        let is_wrapper_key = key_end.is_some_and(|end| {
            matches!(
                trimmed[..end].trim(),
                "rustc-wrapper" | "rustc-workspace-wrapper"
            )
        });
        let value = key_end
            .map(|end| {
                trimmed[end + 1..]
                    .trim()
                    .trim_matches(['"', '\'', '\r', '\n'])
            })
            .unwrap_or("");
        if is_wrapper_key && is_cache_only_wrapper(value) {
            out.push_str(&format!(
                "# {} (compilation cache) removed by CodeLeveler: its daemon outlives the\n\
                 # sandboxed command that starts it and cannot keep that command's temp\n\
                 # directory. A cache changes build speed, not build output.\n\
                 # original: {}",
                value,
                line.trim_end_matches(['\r', '\n'])
            ));
            out.push('\n');
            continue;
        }
        out.push_str(line);
    }
    out
}

/// A host Cargo config we simply do not inherit: it is missing, unreadable, or
/// (Unix) a symlink `O_NOFOLLOW` refused to traverse.
fn is_absent_or_unreadable(error: &std::io::Error) -> bool {
    if matches!(
        error.kind(),
        std::io::ErrorKind::NotFound | std::io::ErrorKind::PermissionDenied
    ) {
        return true;
    }
    #[cfg(unix)]
    {
        error.raw_os_error() == Some(nix::libc::ELOOP)
    }
    #[cfg(not(unix))]
    {
        false
    }
}

fn sync_cargo_config(host: Option<&Path>, private: &cap_std::fs::Dir) -> std::io::Result<()> {
    const MAX_CARGO_CONFIG_BYTES: u64 = 1024 * 1024;
    let host = host
        .map(|host| cap_std::fs::Dir::open_ambient_dir(host, cap_std::ambient_authority()))
        .transpose()?;
    for name in ["config", "config.toml", "credentials", "credentials.toml"] {
        let mut options = cap_std::fs::OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        {
            use cap_std::fs::OpenOptionsExt as _;
            options.custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK);
        }
        let source = match host.as_ref().map(|host| host.open_with(name, &options)) {
            Some(Ok(source)) => Some(source),
            Some(Err(error)) if is_absent_or_unreadable(&error) => None,
            Some(Err(error)) => return Err(error),
            None => None,
        };
        let mut copied = false;
        if let Some(source) = source {
            let metadata = source.metadata()?;
            if metadata.is_file() {
                if metadata.len() > MAX_CARGO_CONFIG_BYTES {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        format!("Cargo {name} exceeds 1 MiB safety limit"),
                    ));
                }
                use std::io::Read as _;
                let mut bytes = Vec::new();
                source
                    .take(MAX_CARGO_CONFIG_BYTES + 1)
                    .read_to_end(&mut bytes)?;
                if bytes.len() as u64 > MAX_CARGO_CONFIG_BYTES {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        format!("Cargo {name} exceeds 1 MiB safety limit"),
                    ));
                }
                // Credentials are copied verbatim; a config may carry an
                // inherited toolchain wrapper the sandbox cannot host.
                if matches!(name, "config" | "config.toml")
                    && let Ok(text) = std::str::from_utf8(&bytes)
                {
                    replace_file(
                        private,
                        name,
                        neutralize_cache_only_wrappers(text).as_bytes(),
                    )?;
                } else {
                    replace_file(private, name, &bytes)?;
                }
                copied = true;
            }
        }
        if !copied {
            remove_entry(private, name)?;
        }
    }
    Ok(())
}

/// A sibling name no other preparation in any process is using.
fn staged_name(name: &str) -> String {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    format!(".{name}.{}.{n}", std::process::id())
}

/// Give `name` these contents in one step, and not at all when it already has
/// them: a Cargo running concurrently reads either the old file or the new one.
fn replace_file(directory: &cap_std::fs::Dir, name: &str, contents: &[u8]) -> std::io::Result<()> {
    let unchanged = directory
        .symlink_metadata(name)
        .is_ok_and(|metadata| metadata.is_file())
        && directory
            .read(name)
            .is_ok_and(|current| current == contents);
    if unchanged {
        return Ok(());
    }
    let staged = staged_name(name);
    remove_entry(directory, &staged)?;
    directory.write(&staged, contents)?;
    directory.rename(&staged, directory, name)
}

/// Windows has no unprivileged symlink, so it cannot build the per-command
/// overlay `CARGO_HOME` the other hosts use. It uses the persistent private one
/// under the tool cache instead: same isolation from the host's `~/.cargo`,
/// same write root, without a link.
#[cfg(windows)]
fn prepare_cargo_home(
    environment: &leveler_core::EnvSnapshot,
    _tool_cache_dir: &cap_std::fs::Dir,
    private_cache_base: &Path,
    tool_cache: &Path,
    workspace: &Path,
    _read_host_cache: bool,
) -> std::io::Result<PathBuf> {
    let private = tool_cache.join("cargo");
    std::fs::create_dir_all(&private)?;
    let private_dir = cap_std::fs::Dir::open_ambient_dir(&private, cap_std::ambient_authority())?;
    let host = host_cargo_home(environment, workspace, Some(private_cache_base));
    sync_cargo_config(host.as_deref(), &private_dir)?;
    Ok(private)
}

/// The overlay `CARGO_HOME`: the host's Cargo config plus links to a registry
/// source. It is one directory per workspace, never one per command or per
/// source — Cargo fingerprints a registry dependency by the path its source is
/// read from, so a home that moved between commands (or between an online
/// command and an `--offline` one) rebuilt every dependency. Concurrent
/// commands share it, so it is refreshed under a lock and only ever changed
/// atomically: a running Cargo never meets a missing link or a half-written
/// config. A command reading the other source switches the links; a Cargo
/// already running against the old ones may then open a crate from the other
/// registry, which holds the same published sources.
#[cfg(not(windows))]
fn prepare_cargo_home(
    environment: &leveler_core::EnvSnapshot,
    tool_cache_dir: &cap_std::fs::Dir,
    private_cache_base: &Path,
    tool_cache: &Path,
    workspace: &Path,
    read_host_cache: bool,
) -> std::io::Result<PathBuf> {
    let name = "cargo-home";
    let mut lock_options = cap_std::fs::OpenOptions::new();
    lock_options.create(true).write(true);
    {
        use cap_std::fs::OpenOptionsExt as _;
        lock_options.custom_flags(nix::libc::O_NOFOLLOW);
    }
    let lock = tool_cache_dir
        .open_with(format!("{name}.lock"), &lock_options)?
        .into_std();
    fs2::FileExt::lock_exclusive(&lock)?;

    let (overlay_dir, overlay) =
        ensure_real_private_child(tool_cache_dir, tool_cache, name.as_ref())?;
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&overlay, std::fs::Permissions::from_mode(0o700))?;
    }
    let host = host_cargo_home(environment, workspace, Some(private_cache_base));
    sync_cargo_config(host.as_deref(), &overlay_dir)?;
    for link in ["registry", "git"] {
        let source = if read_host_cache {
            host.as_ref().map(|host| host.join(link))
        } else {
            Some(tool_cache.join("cargo").join(link))
        };
        let source = source
            .and_then(|source| source.canonicalize().ok())
            .filter(|source| !source.starts_with(workspace));
        match source {
            Some(source) => replace_with_readonly_link(&overlay_dir, &source, link)?,
            // No source this time: nothing a previous command left may stand
            // in for one.
            None => remove_entry(&overlay_dir, link)?,
        }
    }
    drop(lock);
    Ok(overlay)
}

/// Remove one entry without following it, if it is there.
fn remove_entry(directory: &cap_std::fs::Dir, name: &str) -> std::io::Result<()> {
    match directory.symlink_metadata(name) {
        Ok(metadata) if metadata.is_dir() && !metadata.file_type().is_symlink() => {
            directory.remove_dir_all(name)
        }
        Ok(_) => directory.remove_file(name),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

fn prepare_npm_cache(
    environment: &leveler_core::EnvSnapshot,
    scratch: &tempfile::TempDir,
    tool_cache: &Path,
    workspace: &Path,
    read_host_cache: bool,
) -> std::io::Result<PathBuf> {
    let persistent = tool_cache.join("npm");
    // See `prepare_cargo_home`: the overlay is built from symlinks, which
    // Windows cannot create unprivileged.
    if cfg!(windows) || !read_host_cache {
        return Ok(persistent);
    }
    let Some(host) = host_npm_cache(environment, workspace) else {
        return Ok(persistent);
    };

    let overlay = scratch.path().join("npm-overlay");
    let scratch_dir =
        cap_std::fs::Dir::open_ambient_dir(scratch.path(), cap_std::ambient_authority())?;
    scratch_dir.create_dir("npm-overlay")?;
    let overlay_dir = scratch_dir.open_dir("npm-overlay")?;
    overlay_dir.create_dir("_logs")?;
    let content_cache = host
        .join("_cacache")
        .canonicalize()
        .ok()
        .filter(|path| !path.starts_with(workspace));
    if let Some(content_cache) = content_cache {
        replace_with_readonly_link(&overlay_dir, &content_cache, "_cacache")?;
    }
    Ok(overlay)
}

/// Redirect temp files into per-command scratch and write-heavy tool state into
/// the Leveler-owned, per-workspace cache. Host HOME and toolchain trees remain
/// readable, but are no longer writable.
pub(crate) fn apply_sandbox_environment(cmd: &mut Command, paths: &SandboxPaths) {
    let private_tmp = paths.scratch_path().join("tmp");
    for name in ["TMPDIR", "TMP", "TEMP"] {
        cmd.env(name, &private_tmp);
    }
    // The env form of the same inherited setting. `Command::env_remove` only
    // affects this child, never the host session.
    // Empty, not removed: Cargo reads these ahead of every config file, so no
    // ancestor `.cargo/config.toml` can reintroduce a wrapper the sandbox
    // cannot host.
    for name in &paths.wrapper_env_overrides {
        cmd.env(name, "");
    }
    let cache_variables = [
        ("GOCACHE", "go/build"),
        ("GOPATH", "go/path"),
        ("YARN_CACHE_FOLDER", "yarn"),
        ("PNPM_HOME", "pnpm"),
        ("PIP_CACHE_DIR", "pip"),
        ("UV_CACHE_DIR", "uv"),
        ("XDG_CACHE_HOME", "xdg-cache"),
    ];
    for (name, relative) in cache_variables {
        cmd.env(name, paths.tool_cache_path().join(relative));
    }
    cmd.env("CARGO_HOME", &paths.cargo_home);
    cmd.env("GOMODCACHE", &paths.go_mod_cache);
    cmd.env("npm_config_cache", &paths.npm_cache);
    // CodeLeveler's own runtime root. `LEVELER_HOME` is the resolver's first
    // precedence, and every runtime path derives from it, so this isolates
    // locks, state database and daemon control files in one move. Left unset, a
    // confined child resolved the real home and its first runtime write was
    // denied by the very fence the sandbox is supposed to provide.
    cmd.env("LEVELER_HOME", paths.leveler_home());
    // The redirect is deliberate isolation, not the operator's real home. Mark
    // it so `leveler doctor`/`config show` can say "sandbox home, host config
    // not visible" instead of reporting an empty configuration as host truth.
    cmd.env("LEVELER_SANDBOX_HOME", "1");
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The wrapper settings a Cargo config actually applies — comments carry
    /// the neutralization note and must not be mistaken for live settings.
    fn active_wrapper_lines(config: &str) -> Vec<&str> {
        config
            .lines()
            .map(str::trim)
            .filter(|line| !line.starts_with('#'))
            .filter(|line| {
                line.starts_with("rustc-wrapper") || line.starts_with("rustc-workspace-wrapper")
            })
            .collect()
    }

    /// The reader only answers for `build.<key>`: a same-named key under
    /// another table, or a commented-out line, is not a setting.
    #[test]
    fn the_config_reader_only_sees_the_build_table() {
        assert_eq!(
            wrapper_in_config("[build]\nrustc-wrapper = \"sccache\"\n", "rustc-wrapper"),
            Some("sccache".to_string())
        );
        assert_eq!(
            wrapper_in_config("[alias]\nrustc-wrapper = \"sccache\"\n", "rustc-wrapper"),
            None
        );
        assert_eq!(
            wrapper_in_config("[build]\n# rustc-wrapper = \"sccache\"\n", "rustc-wrapper"),
            None
        );
        assert_eq!(
            wrapper_in_config("[build]\nrustc-wrapper = \"\"\n", "rustc-wrapper"),
            None,
            "an explicitly empty setting is not a wrapper"
        );
        assert_eq!(
            wrapper_in_config(
                "[build]\nrustc-workspace-wrapper = 'cachepot'\n",
                "rustc-workspace-wrapper"
            ),
            Some("cachepot".to_string())
        );
    }

    /// A cache wrapper is dropped, and the reason survives in the file so the
    /// sandbox's config is self-explaining rather than mysteriously different
    /// from the host's.
    #[test]
    fn a_cache_only_wrapper_is_neutralized_with_its_reason() {
        let out = neutralize_cache_only_wrappers(
            "[build]\nrustc-wrapper = \"sccache\"\nincremental = true\n",
        );
        assert!(active_wrapper_lines(&out).is_empty(), "{out}");
        assert!(out.contains("removed by CodeLeveler"), "{out}");
        assert!(
            out.contains("original: rustc-wrapper = \"sccache\""),
            "{out}"
        );
        // Everything else survives untouched.
        assert!(out.contains("[build]"));
        assert!(out.contains("incremental = true"));
    }

    #[test]
    fn an_absolute_path_to_a_cache_wrapper_is_recognized() {
        for value in [
            "/opt/homebrew/bin/sccache",
            "/usr/local/bin/cachepot",
            "C:\\tools\\sccache.exe",
        ] {
            let out =
                neutralize_cache_only_wrappers(&format!("[build]\nrustc-wrapper = \"{value}\"\n"));
            assert!(active_wrapper_lines(&out).is_empty(), "{value}: {out}");
        }
    }

    #[test]
    fn the_workspace_wrapper_key_is_covered_too() {
        let out =
            neutralize_cache_only_wrappers("[build]\nrustc-workspace-wrapper = \"sccache\"\n");
        assert!(active_wrapper_lines(&out).is_empty(), "{out}");
    }

    /// The narrow part of the contract: a wrapper we cannot prove is a cache
    /// may carry real semantics (instrumentation, a custom compiler), so it is
    /// inherited exactly as written — even though it may then fail in the
    /// sandbox. Guessing here would silently change what the build means.
    #[test]
    fn an_unknown_wrapper_is_left_exactly_as_configured() {
        let config = "[build]\nrustc-wrapper = \"my-instrumenting-wrapper\"\n";
        assert_eq!(neutralize_cache_only_wrappers(config), config);
        assert_eq!(active_wrapper_lines(config).len(), 1);
        let by_path = "[build]\nrustc-wrapper = \"/opt/team/bin/coverage-rustc\"\n";
        assert_eq!(neutralize_cache_only_wrappers(by_path), by_path);
    }

    #[test]
    fn a_config_without_any_wrapper_is_byte_identical() {
        let config = "[net]\nretry = 3\n\n[build]\nincremental = true\njobs = 4\n";
        assert_eq!(neutralize_cache_only_wrappers(config), config);
    }

    fn wrapper_env(entries: &[(&str, &str)], workspace: &Path) -> leveler_core::EnvSnapshot {
        leveler_core::EnvSnapshot::new(
            entries
                .iter()
                .map(|(name, value)| {
                    (
                        std::ffi::OsString::from(*name),
                        std::ffi::OsString::from(*value),
                    )
                })
                .collect::<Vec<_>>(),
            workspace.to_path_buf(),
            std::env::temp_dir(),
        )
    }

    /// Cargo accepts the generic `CARGO_BUILD_RUSTC_WRAPPER` form for the same
    /// setting. Our experiment against the real cargo confirms it overrides
    /// `.cargo/config.toml` (the dedicated `RUSTC_WRAPPER` outranks it). A
    /// sandbox that ignored the generic form would run sccache against a temp
    /// root that disappears with the command.
    #[test]
    fn the_env_form_of_a_cache_wrapper_is_neutralized_too() {
        let workspace = tempfile::tempdir().unwrap();
        let env = wrapper_env(
            &[("CARGO_BUILD_RUSTC_WRAPPER", "sccache")],
            workspace.path(),
        );
        let overrides = wrapper_env_overrides(&env, workspace.path(), None);
        assert!(
            overrides.contains(&"CARGO_BUILD_RUSTC_WRAPPER"),
            "{overrides:?}"
        );
        assert!(overrides.contains(&"RUSTC_WRAPPER"), "{overrides:?}");

        let workspace_wrapper = wrapper_env(
            &[("CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER", "/opt/bin/cachepot")],
            workspace.path(),
        );
        let overrides = wrapper_env_overrides(&workspace_wrapper, workspace.path(), None);
        assert!(
            overrides.contains(&"CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER"),
            "{overrides:?}"
        );
    }

    /// Cargo's precedence is the dedicated variable, then the generic form,
    /// then the config. A custom wrapper in the dedicated variable shadows a
    /// cache in the generic one, so the cache decision must not blank the
    /// setting that really runs.
    #[test]
    fn a_dedicated_unknown_wrapper_shadows_the_env_form_cache() {
        let workspace = tempfile::tempdir().unwrap();
        let env = wrapper_env(
            &[
                ("RUSTC_WRAPPER", "/opt/team/bin/instrument-rustc"),
                ("CARGO_BUILD_RUSTC_WRAPPER", "sccache"),
            ],
            workspace.path(),
        );
        let overrides = wrapper_env_overrides(&env, workspace.path(), None);
        assert!(overrides.is_empty(), "{overrides:?}");
    }

    #[cfg(unix)]
    use std::time::Duration;

    /// FIFOs and symlinks are the Unix shape of this hazard; Windows has no
    /// `mkfifo` and no unprivileged symlink to build the fixture from.
    #[cfg(unix)]
    #[test]
    fn cargo_config_fifo_and_symlink_are_never_followed() {
        let host = tempfile::tempdir().unwrap();
        let private = tempfile::tempdir().unwrap();
        let fifo = host.path().join("config.toml");
        let status = std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .expect("mkfifo must be available on Unix");
        assert!(status.success());
        let outside = host.path().join("outside-credentials");
        std::fs::write(&outside, "[registry]\ntoken = 'secret'\n").unwrap();
        std::os::unix::fs::symlink(&outside, host.path().join("credentials.toml")).unwrap();

        let private_dir =
            cap_std::fs::Dir::open_ambient_dir(private.path(), cap_std::ambient_authority())
                .unwrap();
        let started = std::time::Instant::now();
        sync_cargo_config(Some(host.path()), &private_dir).unwrap();
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "opening a hostile FIFO must not block"
        );
        assert!(!private.path().join("config.toml").exists());
        assert!(!private.path().join("credentials.toml").exists());
    }

    // ── sandbox lease + reaper (D2) ─────────────────────────────────────────

    /// S1: a lease creates and holds `<scratch>.lock`; dropping it removes the
    /// lock file (the graceful RAII path).
    #[test]
    fn lease_holds_then_removes_its_lock_on_drop() {
        let root = tempfile::tempdir().unwrap();
        let scratch = root.path().join("codeleveler-sandbox-abc");
        std::fs::create_dir(&scratch).unwrap();
        let lock = scratch.with_extension("lock");

        let lease = acquire_sandbox_lease(&scratch).unwrap();
        assert!(lock.exists(), "the lease creates its sidecar lock");
        drop(lease);
        assert!(!lock.exists(), "dropping the lease removes the lock file");
    }

    /// S2: the reaper reclaims an orphan whose lock is free (owner gone) —
    /// removing both the scratch tree and the lock.
    #[test]
    fn reaper_reclaims_an_orphan_with_a_free_lock() {
        let root = tempfile::tempdir().unwrap();
        let scratch = root.path().join("codeleveler-sandbox-dead");
        std::fs::create_dir(&scratch).unwrap();
        std::fs::write(scratch.join("residue"), b"x").unwrap();
        // Simulate a crashed owner: lock file left behind, no live flock.
        std::fs::write(scratch.with_extension("lock"), b"").unwrap();

        reap_orphaned_sandboxes(root.path());

        assert!(!scratch.exists(), "orphan scratch tree is removed");
        assert!(
            !scratch.with_extension("lock").exists(),
            "orphan lock is removed"
        );
    }

    /// S3: a live lease is never reaped — its held flock is the proof of life.
    #[test]
    fn reaper_leaves_a_live_lease_untouched() {
        let root = tempfile::tempdir().unwrap();
        let scratch = root.path().join("codeleveler-sandbox-live");
        std::fs::create_dir(&scratch).unwrap();
        let _lease = acquire_sandbox_lease(&scratch).unwrap();

        reap_orphaned_sandboxes(root.path());

        assert!(scratch.exists(), "a live-leased scratch must survive");
        assert!(scratch.with_extension("lock").exists());
    }

    /// Another process's reaper can run while a command is taking its lease.
    /// It must never see the lease file before the lock is held, or it reclaims
    /// a scratch that is about to be used (the command then fails with
    /// "create private sandbox scratch directory: No such file or directory").
    #[test]
    fn a_reaper_racing_a_new_lease_never_reclaims_it() {
        let root = tempfile::tempdir().unwrap();
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let reaper = {
            let root = root.path().to_path_buf();
            let stop = stop.clone();
            std::thread::spawn(move || {
                while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                    reap_orphaned_sandboxes(&root);
                }
            })
        };
        let mut lost = 0;
        for _ in 0..3000 {
            let scratch = tempfile::Builder::new()
                .prefix("codeleveler-sandbox-")
                .tempdir_in(root.path())
                .unwrap();
            let lease = acquire_sandbox_lease(scratch.path()).unwrap();
            if !scratch.path().is_dir() {
                lost += 1;
            }
            drop(lease);
        }
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
        reaper.join().unwrap();
        assert_eq!(lost, 0, "scratches reclaimed while being leased");
    }

    /// S4: fail-closed — a scratch dir with no lock sidecar is left alone rather
    /// than deleted on a guess.
    #[test]
    fn reaper_is_fail_closed_without_a_lock() {
        let root = tempfile::tempdir().unwrap();
        let scratch = root.path().join("codeleveler-sandbox-nolock");
        std::fs::create_dir(&scratch).unwrap();
        std::fs::write(scratch.join("keep"), b"x").unwrap();

        reap_orphaned_sandboxes(root.path());

        assert!(
            scratch.exists(),
            "a lock-less dir is ambiguous and must be left untouched"
        );
    }

    /// Build a real `SandboxPaths` rooted at an isolated `LEVELER_HOME`, with a
    /// workspace that is a *separate* tree (so the home is outside it).
    fn prepared_paths() -> (tempfile::TempDir, tempfile::TempDir, SandboxPaths) {
        let home = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(workspace.path().join("ws")).unwrap();
        let ws = workspace.path().join("ws");
        let env = leveler_core::EnvSnapshot::new(
            [(
                std::ffi::OsString::from("LEVELER_HOME"),
                home.path().as_os_str().to_os_string(),
            )],
            std::path::PathBuf::new(),
            std::env::temp_dir(),
        );
        let paths = prepare_sandbox_paths(&env, &ws, false, false).expect("prepare paths");
        (home, workspace, paths)
    }

    #[test]
    fn sandbox_environment_marks_the_redirected_home() {
        let (_home, _ws, paths) = prepared_paths();
        let mut cmd = Command::new("leveler-test");
        apply_sandbox_environment(&mut cmd, &paths);
        let marked = cmd.as_std().get_envs().any(|(key, value)| {
            key == std::ffi::OsStr::new("LEVELER_SANDBOX_HOME")
                && value == Some(std::ffi::OsStr::new("1"))
        });
        assert!(
            marked,
            "confined children must know their LEVELER_HOME is a sandbox home"
        );
    }

    /// S1 (synchronous): a live `SandboxPaths` holds its lease — the reaper
    /// cannot reclaim it — and dropping it removes both the scratch and lock.
    #[test]
    fn synchronous_paths_hold_the_lease_until_dropped() {
        let (_home, _ws, paths) = prepared_paths();
        let scratch = paths.scratch_path().to_path_buf();
        let lock = scratch.with_extension("lock");
        let sandboxes_root = scratch.parent().unwrap().to_path_buf();
        assert!(scratch.is_dir() && lock.exists());

        reap_orphaned_sandboxes(&sandboxes_root);
        assert!(
            scratch.exists(),
            "a live command's scratch must survive reap"
        );

        drop(paths);
        assert!(!scratch.exists() && !lock.exists());
    }

    /// S2 + S4 (background): `into_scratch` transfers the lease with the
    /// scratch, so a backgrounded command keeps its lock (reaper leaves it);
    /// dropping the transferred handle reclaims both.
    #[test]
    fn into_scratch_carries_the_lease_for_the_scratch_lifetime() {
        let (_home, _ws, paths) = prepared_paths();
        let scratch = paths.scratch_path().to_path_buf();
        let lock = scratch.with_extension("lock");
        let sandboxes_root = scratch.parent().unwrap().to_path_buf();

        let held = paths.into_scratch();
        assert_eq!(held.path(), scratch, "the same scratch is transferred");

        // S2: still leased after the transfer — the reaper must not reclaim it.
        reap_orphaned_sandboxes(&sandboxes_root);
        assert!(scratch.exists(), "transferred scratch keeps its lease live");
        assert!(lock.exists());

        // S4: dropping the background owner cleans up scratch + lock.
        drop(held);
        assert!(!scratch.exists() && !lock.exists());
    }

    /// Cargo fingerprints a registry dependency by the path its source is read
    /// from, so a `CARGO_HOME` that moves between commands rebuilds every
    /// dependency on every command. Each command in a workspace gets the same
    /// one — whichever registry source it reads — and the child may write into
    /// it (Cargo keeps its package lock there) without being able to replace
    /// the directory.
    #[cfg(unix)]
    #[test]
    fn a_workspace_keeps_one_cargo_home_across_commands() {
        let (home, workspace, first) = prepared_paths();
        let env = leveler_core::EnvSnapshot::new(
            [(
                std::ffi::OsString::from("LEVELER_HOME"),
                home.path().as_os_str().to_os_string(),
            )],
            std::path::PathBuf::new(),
            std::env::temp_dir(),
        );
        let ws = workspace.path().join("ws");
        let second = prepare_sandbox_paths(&env, &ws, false, false).expect("prepare paths");
        assert_ne!(first.scratch_path(), second.scratch_path());
        assert_eq!(first.cargo_home, second.cargo_home);
        assert!(!first.cargo_home.starts_with(first.scratch_path()));
        assert!(first.cargo_home.starts_with(first.tool_cache_path()));
        assert!(
            first.cache_write_roots().contains(&first.cargo_home),
            "{:?}",
            first.cache_write_roots()
        );
        drop(first);
        let (third, fourth) = (
            prepare_sandbox_paths(&env, &ws, true, false).expect("prepare paths"),
            prepare_sandbox_paths(&env, &ws, true, false).expect("prepare paths"),
        );
        assert_eq!(third.cargo_home, fourth.cargo_home);
        assert_eq!(
            third.cargo_home, second.cargo_home,
            "an offline command reads the same path as an online one"
        );
        assert!(third.cargo_home.is_dir());
        assert!(second.cargo_home.is_dir(), "a dropped command keeps it");
    }

    /// Zero Workspace Pollution, exercised for real: running the full
    /// sandbox+cache initialization must not create or mutate anything inside
    /// the workspace, and both the scratch and the tool cache must land in the
    /// canonical home namespaces (`run/sandboxes`, `cache/tools`).
    #[test]
    fn sandbox_init_writes_nothing_into_the_workspace() {
        let home = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let ws = workspace.path().join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::write(ws.join("main.rs"), "fn main() {}").unwrap();
        let names = |dir: &Path| {
            let mut v: Vec<_> = std::fs::read_dir(dir)
                .unwrap()
                .flatten()
                .map(|e| e.file_name())
                .collect();
            v.sort();
            v
        };
        let before = names(&ws);

        let env = leveler_core::EnvSnapshot::new(
            [(
                std::ffi::OsString::from("LEVELER_HOME"),
                home.path().as_os_str().to_os_string(),
            )],
            std::path::PathBuf::new(),
            std::env::temp_dir(),
        );
        let paths = prepare_sandbox_paths(&env, &ws, false, false).expect("prepare paths");

        assert_eq!(
            before,
            names(&ws),
            "sandbox init must not touch the workspace"
        );
        assert!(
            !ws.join(".leveler").exists(),
            "no `.leveler` may appear in the workspace"
        );
        let home_root = home.path().canonicalize().unwrap();
        assert!(
            paths
                .scratch_path()
                .starts_with(home_root.join("run/sandboxes"))
        );
        assert!(
            paths
                .tool_cache_path()
                .starts_with(home_root.join("cache/tools"))
        );
    }
}
