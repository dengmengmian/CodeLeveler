//! Policy for the Linux syscall fence over missing protected paths.
//!
//! `bwrap` can bind only an existing destination, so a protected path that
//! does not exist yet has no read-only mount. The kernel mechanism (a
//! `seccomp` user-notification supervisor that performs creation syscalls
//! itself) lives in the audited `unsafe` crate `leveler-linux-confine`; this
//! module decides *what* to protect and refuses the command when the fence
//! cannot be established.
//!
//! The protected set is [`protected_write_paths`]: the same list the macOS
//! profile binds read-only and the Windows integrity lease labels. The fence
//! additionally denies creating any entry named `AGENTS.md` below a writable
//! root, matching the macOS path rule for nested project instructions.

use std::ffi::OsString;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use crate::WriteScope;
use crate::command::protected_write_paths;

/// The policy handed to the kernel supervisor, retained so a failed
/// activation keeps the reason.
pub(crate) struct FenceSpec {
    policy: leveler_linux_confine::FencePolicy,
}

pub(crate) type LinuxFence = leveler_linux_confine::Fence;

/// Decide whether this scope needs the syscall fence. `None` means every
/// protected path already exists and the `bwrap` read-only bind covers it.
pub(crate) fn prepare(
    scope: &WriteScope,
    writable_roots: &[PathBuf],
    runtime_control_roots: &[PathBuf],
    environment_path: Option<OsString>,
) -> Result<Option<FenceSpec>, String> {
    if scope.root().is_none() {
        return Ok(None);
    }
    let mut protected = Vec::new();
    let mut needs_fence = false;
    for path in protected_write_paths(scope) {
        match std::fs::symlink_metadata(&path) {
            Ok(metadata) => {
                // An existing regular path is re-bound read-only by bwrap. A
                // symlink is not: the bind would cover its target, not the
                // name the sandbox resolves, so it stays in the fence.
                if metadata.file_type().is_symlink() {
                    needs_fence = true;
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                needs_fence = true;
            }
            Err(error) => {
                return Err(format!(
                    "cannot inspect protected path {}: {error}",
                    path.display()
                ));
            }
        }
        // Existing protected paths still belong in the fence policy: while
        // the fence is active it performs allowed creation syscalls itself
        // in the supervisor's mount namespace, outside the bwrap read-only
        // bind. Omitting an existing `.git` here let creations bypass it.
        let canonical = canonicalize_with_missing_tail(&path)?;
        if !protected.contains(&canonical) {
            protected.push(canonical);
        }
    }
    if !needs_fence {
        return Ok(None);
    }
    // The supervisor also performs creation syscalls for paths that bwrap
    // hides behind an empty tmpfs or `/dev/null` bind; protect those control
    // paths from the same supervisor-side bypass.
    for path in runtime_control_roots {
        let canonical = canonicalize_with_missing_tail(path)?;
        if !protected.contains(&canonical) {
            protected.push(canonical);
        }
    }
    let roots = writable_roots
        .iter()
        .filter(|path| path.is_dir())
        .map(|path| path.canonicalize().unwrap_or_else(|_| path.clone()))
        .collect::<Vec<_>>();
    let launcher = resolve_launcher(environment_path)
        .ok_or_else(|| "the Linux sandbox launcher `bwrap` was not found on PATH".to_string())?;
    Ok(Some(FenceSpec {
        policy: leveler_linux_confine::FencePolicy {
            protected,
            writable_roots: roots,
            launcher,
        },
    }))
}

/// Canonicalize the deepest existing ancestor and append the missing tail, so
/// the comparison uses the same resolved spelling the supervisor observes.
fn canonicalize_with_missing_tail(path: &Path) -> Result<PathBuf, String> {
    let mut tail: Vec<OsString> = Vec::new();
    let mut cursor = path.to_path_buf();
    loop {
        match cursor.canonicalize() {
            Ok(mut base) => {
                for name in tail.iter().rev() {
                    base.push(name);
                }
                return Ok(base);
            }
            Err(_) => {
                let Some(name) = cursor.file_name().map(|name| name.to_os_string()) else {
                    return Err(format!("cannot resolve protected path {}", path.display()));
                };
                tail.push(name);
                let Some(parent) = cursor.parent() else {
                    return Err(format!("cannot resolve protected path {}", path.display()));
                };
                if parent == cursor {
                    return Err(format!("cannot resolve protected path {}", path.display()));
                }
                cursor = parent.to_path_buf();
            }
        }
    }
}

fn resolve_launcher(environment_path: Option<OsString>) -> Option<(u64, u64)> {
    let path = environment_path.or_else(|| std::env::var_os("PATH"))?;
    for directory in std::env::split_paths(&path) {
        let candidate = if directory.as_os_str().is_empty() {
            PathBuf::from("bwrap")
        } else {
            directory.join("bwrap")
        };
        let Ok(metadata) = std::fs::metadata(&candidate) else {
            continue;
        };
        if metadata.is_file() {
            return Some((metadata.dev(), metadata.ino()));
        }
    }
    None
}

/// Attach the filter to the sandbox launcher. The returned launcher must be
/// activated after `spawn`; the child blocks in the kernel until then.
pub(crate) fn install(
    cmd: &mut std::process::Command,
    spec: FenceSpec,
) -> io::Result<leveler_linux_confine::FenceLauncher> {
    leveler_linux_confine::install(cmd, spec.policy)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fence_policy_covers_existing_protected_paths_and_runtime_controls() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let ws = tmp.path().join("ws");
        std::fs::create_dir_all(ws.join(".git")).expect("git dir");
        std::fs::write(ws.join(".git/config"), "ORIGINAL").expect("git config");
        let sockets = ws.join("runtime/sockets");
        std::fs::create_dir_all(&sockets).expect("sockets");
        let hooks = ws.join("runtime/hooks.yaml");
        std::fs::write(&hooks, "ORIGINAL").expect("hooks");
        let path = std::env::var_os("PATH");
        if resolve_launcher(path.clone()).is_none() {
            eprintln!("skipping: bwrap is not installed");
            return;
        }
        let scope = WriteScope::Workspace { root: ws.clone() };
        let spec = prepare(
            &scope,
            std::slice::from_ref(&ws),
            &[sockets.clone(), hooks.clone()],
            path,
        )
        .expect("prepare")
        .expect("missing AGENTS.md requires the fence");
        let protected = spec.policy.protected;
        let canonical_ws = ws.canonicalize().expect("canonical ws");
        assert!(
            protected
                .iter()
                .any(|path| path == &canonical_ws.join(".git")),
            "existing protected .git must stay in the fence policy: {protected:?}"
        );
        assert!(
            protected
                .iter()
                .any(|path| path == &canonical_ws.join("runtime/sockets")),
            "runtime control directory must stay protected: {protected:?}"
        );
        assert!(
            protected
                .iter()
                .any(|path| path == &canonical_ws.join("runtime/hooks.yaml")),
            "runtime control file must stay protected: {protected:?}"
        );
        assert!(
            protected.iter().any(|path| path.ends_with("AGENTS.md")),
            "missing protected path must stay in the policy: {protected:?}"
        );
    }
}
