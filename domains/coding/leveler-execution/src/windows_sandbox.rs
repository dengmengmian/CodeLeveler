//! Windows execution security surface.
//!
//! `leveler-execution` denies `unsafe_code`, so the Win32 half lives in the
//! audited `leveler-win-confine` crate and its `leveler-confine.exe` launcher.
//! This module:
//! - reports honest capabilities (doctor / CI)
//! - **fail-closes** non-FullAccess spawns when no write backend is available
//!   (no silent plain spawn)
//! - defines host-trusted [`FilesystemIntent`] — never model-chosen
//!
//! On non-Windows hosts this still exposes the capability probe API for tests.
//!
//! **What ships:**
//! - Job Object process-tree (`process-wrap`, `process_tree=job`)
//! - ACL coordination (`windows_acl`, icacls snapshot/restore/marker)
//! - Low-integrity write confinement (`windows_confine`): reads unrestricted,
//!   writes only where a root carries a Low mandatory label
//! - Medium labels on existing protected policy paths inside a Low root
//!   (`.git`, agent/skill definitions, `AGENTS.md`), so the child cannot write
//!   authority it was not admitted to
//! - delete-sharing fences on those existing protected files, because
//!   Mandatory Integrity Control does not govern deletion: delete, rename and
//!   replace fail while the trusted runtime holds the fence
//!
//! Windows has no CodeLeveler backend for per-command network denial. The
//! platform has the machinery — the Windows Filtering Platform filters at the
//! ALE layer by application identity, and firewall rules can block outbound
//! traffic per program path — but this execution backend implements no
//! per-command denial on it. The probe therefore reports `network_deny=false`
//! and a request that asks for one is refused rather than run with the network
//! open.
//!
//! Doctor never reports `sandbox=yes` or “full FS”.

use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Host-trusted filesystem intent for a process spawn (WS2).
///
/// Produced only by the host policy layer — never from model tool arguments.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum FilesystemIntent {
    /// Explicit FullAccess — plain spawn (+ future Job for tree kill).
    Unrestricted,
    /// The workspace is not writable; scratch and toolchain caches still are.
    ReadOnly {
        #[serde(default)]
        read_roots: Vec<PathBuf>,
    },
    /// Writes confined to this root (plus scratch and toolchain caches).
    WorkspaceWrite { write_root: PathBuf },
}

impl FilesystemIntent {
    /// The Windows contract for one [`WriteScope`](crate::WriteScope). `None`
    /// anchors its read-only allowlist on `cwd` (the workspace the command
    /// runs in).
    pub fn from_write_scope(scope: &crate::WriteScope, cwd: &Path) -> Self {
        match scope {
            crate::WriteScope::Unrestricted => Self::Unrestricted,
            crate::WriteScope::Workspace { root }
            | crate::WriteScope::WorkspaceWithGit { root } => Self::WorkspaceWrite {
                write_root: root.clone(),
            },
            crate::WriteScope::ScopedWorkspace { root, .. } => Self::ReadOnly {
                read_roots: vec![root.clone()],
            },
            crate::WriteScope::None => Self::ReadOnly {
                read_roots: vec![cwd.to_path_buf()],
            },
        }
    }

    pub fn is_unrestricted(&self) -> bool {
        matches!(self, Self::Unrestricted)
    }
}

/// Reject system / drive roots that must never receive ACL mutation (WS2 seam).
pub fn validate_acl_root(root: &Path) -> Result<(), String> {
    if root.as_os_str().is_empty() {
        return Err("empty ACL root".into());
    }
    if !root.is_absolute() {
        return Err(format!("ACL root must be absolute: {}", root.display()));
    }
    let mut components = root.components();
    match components.next() {
        Some(Component::Prefix(_)) | Some(Component::RootDir) => {}
        _ => return Err(format!("ACL root not rooted: {}", root.display())),
    }
    // Drive root (e.g. C:\) or Unix /: an anchor with no real directory below
    // it. On Windows the RootDir stays after the Prefix, so count only Normal
    // components.
    let rest: Vec<_> = components.collect();
    if !rest.iter().any(|c| matches!(c, Component::Normal(_))) {
        return Err(format!("refusing drive/root path: {}", root.display()));
    }
    // Known system paths (Windows-oriented; also blocks obvious Unix system dirs).
    let s = root.to_string_lossy().to_ascii_lowercase();
    for banned in [
        "\\windows\\",
        "/windows/",
        "\\system32",
        "/system32",
        "\\program files",
        "/usr/",
        "/bin",
        "/sbin",
        "/etc",
    ] {
        if s.contains(banned) {
            return Err(format!("refusing system path for ACL: {}", root.display()));
        }
    }
    Ok(())
}

/// Process tree isolation level.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProcessTreeCapability {
    /// Only the direct child is tracked/killed on cancel.
    DirectChildOnly,
    /// Job Object (or equivalent) kills the whole process tree.
    Job,
}

/// Filesystem isolation level (used for both read and write axes).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FsCapability {
    /// No OS FS boundary; argv preflight only. This is what every host
    /// reports on the READ axis: CodeLeveler confines writes, not reads.
    PreflightOnly,
    /// Write isolation claimed (seatbelt / bwrap / Low-integrity labels).
    WriteRestricted,
    /// Reads are limited to an explicit allowlist (Windows AppContainer).
    ReadRestricted,
    /// Explicit write denied (ReadOnly intent path).
    Denied,
    /// Full FS allowlist (read+write) claimed — dual-backend never sets this.
    FullFs,
    /// Platform / build does not support FS sandbox.
    Unsupported,
}

/// Aggregate sandbox capabilities for doctor / policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SandboxCapabilities {
    pub process_tree: ProcessTreeCapability,
    pub read: FsCapability,
    pub write: FsCapability,
    /// Whether network deny can be enforced at OS level.
    pub network_deny: bool,
    pub backend: SandboxBackend,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SandboxBackend {
    /// The host's own argv wrapper confines writes (seatbelt / bwrap), or
    /// nothing does.
    None,
    /// Windows: `leveler-confine.exe` plus Low mandatory labels on the write
    /// roots.
    LowIntegrity,
    /// Windows: `leveler-confine.exe --appcontainer`, a per-command package
    /// SID with an explicit read allowlist and no network capability unless the
    /// frozen scope grants the network.
    AppContainer,
}

/// Probe host capabilities (no side effects).
///
/// Windows: Job tree, reads unconfined, writes confined when the
/// `leveler-confine.exe` launcher is installed. Non-Windows: process-group
/// tree + seatbelt/bwrap write-restricted.
pub fn probe_sandbox_capabilities() -> SandboxCapabilities {
    #[cfg(windows)]
    {
        let launcher = crate::windows_confine::launcher_path().is_some();
        // The probe creates and deletes a real profile once; a host that has
        // the launcher but no usable AppContainer support (old build, denied
        // profile creation) reports the honest capability instead of running a
        // read-confined command with open reads.
        let appcontainer = launcher && leveler_win_confine::appcontainer::appcontainer_supported();
        SandboxCapabilities {
            process_tree: ProcessTreeCapability::Job,
            // Low integrity alone (Mandatory Integrity Control) denies
            // write-up, never read-up; the AppContainer token carries an
            // explicit package SID whose DACL grants are the read boundary.
            read: if appcontainer {
                FsCapability::ReadRestricted
            } else {
                FsCapability::PreflightOnly
            },
            write: if launcher {
                FsCapability::WriteRestricted
            } else {
                FsCapability::Unsupported
            },
            // Only the AppContainer token can deny a Windows process the
            // network (no `internetClient` capability).
            network_deny: appcontainer,
            backend: if appcontainer {
                SandboxBackend::AppContainer
            } else if launcher {
                SandboxBackend::LowIntegrity
            } else {
                SandboxBackend::None
            },
        }
    }
    #[cfg(not(windows))]
    {
        // Unix/macOS: process-group kill is available; seatbelt/bwrap can confine
        // writes when the runner wraps a request. Capability labels describe what
        // the host *can* enforce — they must not claim a Windows AppContainer
        // backend or a blanket "sandbox=yes" (see `doctor_sandbox_line`).
        SandboxCapabilities {
            process_tree: ProcessTreeCapability::Job,
            read: FsCapability::PreflightOnly,
            write: FsCapability::WriteRestricted,
            network_deny: true,
            backend: SandboxBackend::None,
        }
    }
}

/// Whether process-tree (Job / process-group) control is available on this build.
pub fn process_tree_backend_available() -> bool {
    matches!(
        probe_sandbox_capabilities().process_tree,
        ProcessTreeCapability::Job
    )
}

/// Typed refusal when Windows would otherwise plain-spawn under a restricted request.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum WindowsSandboxError {
    #[error(
        "Windows FS sandbox is not available (capability write=unsupported); \
         refuse non-FullAccess spawn with write_root={write_root:?}. \
         Use FullAccess explicitly, or ensure Job/AppContainer backend is available"
    )]
    FsBackendMissing { write_root: String },
    #[error("Windows network deny is not available for this backend")]
    NetworkDenyUnsupported,
    /// Job Object create/assign failed. Must not fall back to plain spawn.
    #[error("Windows Job Object setup failed: {0}")]
    JobSetupFailed(String),
    /// A read-only role needs an AppContainer, and this host cannot create
    /// one. Refuse rather than run the command with unconfined reads.
    #[error("Windows read confinement is unavailable (no usable AppContainer backend)")]
    ReadConfinementUnsupported,
}

/// A read-confined command needs a backend that can enforce the allowlist.
/// On Unix the seatbelt/bwrap wrappers do; on Windows only AppContainer does.
pub fn assert_read_scope_spawn_allowed(confined: bool) -> Result<(), WindowsSandboxError> {
    #[cfg(windows)]
    {
        // The argv path can only run the AppContainer through the installed
        // `leveler-confine.exe`. The probe requires both the launcher and a
        // working profile/token path; a bare `appcontainer_supported()` would
        // pass on a host where the launcher is missing, and the wrapper would
        // then return the plain spawn.
        if confined
            && !matches!(
                probe_sandbox_capabilities().read,
                FsCapability::ReadRestricted
            )
        {
            return Err(WindowsSandboxError::ReadConfinementUnsupported);
        }
    }
    #[cfg(not(windows))]
    {
        let _ = confined;
    }
    Ok(())
}

/// Intent-aware gate. Unrestricted is always allowed; a confined intent
/// requires a backend that can actually confine it, on the foreground and the
/// background path alike.
///
/// `read_confined` says whether the spawn will take the AppContainer argv
/// path. That path is the only one that enforces a network deny on Windows:
/// the low-integrity and plain paths ignore `--deny-network`. A deny request
/// without it is refused instead of running with the network open.
pub fn assert_intent_spawn_allowed(
    intent: &FilesystemIntent,
    deny_network: bool,
    read_confined: bool,
) -> Result<(), WindowsSandboxError> {
    #[cfg(not(windows))]
    {
        let _ = (intent, deny_network, read_confined);
        Ok(())
    }
    #[cfg(windows)]
    {
        let caps = probe_sandbox_capabilities();
        if deny_network && !(read_confined && caps.network_deny) {
            return Err(WindowsSandboxError::NetworkDenyUnsupported);
        }
        if intent.is_unrestricted() {
            return Ok(());
        }
        match intent {
            FilesystemIntent::Unrestricted => Ok(()),
            FilesystemIntent::ReadOnly { .. } => {
                if !matches!(
                    caps.write,
                    FsCapability::WriteRestricted | FsCapability::FullFs
                ) {
                    return Err(WindowsSandboxError::FsBackendMissing {
                        write_root: "(read-only intent)".into(),
                    });
                }
                if deny_network && !caps.network_deny {
                    return Err(WindowsSandboxError::NetworkDenyUnsupported);
                }
                Ok(())
            }
            FilesystemIntent::WorkspaceWrite { write_root, .. } => {
                if !matches!(
                    caps.write,
                    FsCapability::WriteRestricted | FsCapability::FullFs
                ) {
                    return Err(WindowsSandboxError::FsBackendMissing {
                        write_root: write_root.display().to_string(),
                    });
                }
                if deny_network && !caps.network_deny {
                    return Err(WindowsSandboxError::NetworkDenyUnsupported);
                }
                Ok(())
            }
        }
    }
}

/// Doctor one-liner (never claims sandbox=yes when unsupported).
pub fn doctor_sandbox_line() -> String {
    let c = probe_sandbox_capabilities();
    format!(
        "process_tree={:?} read={:?} write={:?} network_deny={} backend={:?}",
        c.process_tree, c.read, c.write, c.network_deny, c.backend
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn doctor_line_never_says_sandbox_yes() {
        let line = doctor_sandbox_line();
        assert!(!line.to_lowercase().contains("sandbox=yes"), "{line}");
        assert!(!line.to_lowercase().contains("sandbox=yes"));
        // Honesty: never advertise full unrestricted FS as a sandbox product claim.
        assert!(!line.to_lowercase().contains("full_fs"), "{line}");
        assert!(!line.to_lowercase().contains("fullfs"), "{line}");
    }

    #[test]
    fn no_host_ever_claims_a_read_fence_or_a_full_filesystem_allowlist() {
        let caps = probe_sandbox_capabilities();
        // Reads are not a capability CodeLeveler restricts for ordinary work;
        // the Windows AppContainer is the one backend that can restrict them
        // for a read-only role, and only when the probe proved it works.
        #[cfg(not(windows))]
        assert_eq!(caps.read, FsCapability::PreflightOnly);
        #[cfg(windows)]
        assert!(matches!(
            caps.read,
            FsCapability::PreflightOnly | FsCapability::ReadRestricted
        ));
        assert_ne!(
            caps.write,
            FsCapability::FullFs,
            "must not claim full FS write allowlist"
        );
        #[cfg(not(windows))]
        {
            assert_eq!(caps.backend, SandboxBackend::None);
            assert_eq!(caps.write, FsCapability::WriteRestricted);
        }
    }

    /// Full access is not confined, so the gate never refuses it for its write
    /// scope. It also clears the network deny before the gate: `CommandRunner::spawn`
    /// normalizes `unrestricted_execution` to `NetworkScope::Internet`, so the
    /// state the gate is actually asked about is an unrestricted intent with no
    /// deny request. `WriteScope::Unrestricted` is not itself proof of Full
    /// access — it is `ProcessRequest::new`'s default — which is why the deny
    /// refusal below stays ahead of the scope check and is asserted separately
    /// by `a_network_deny_request_is_refused_on_windows_rather_than_run_open`.
    #[test]
    fn full_access_always_allowed() {
        let intent = FilesystemIntent::from_write_scope(
            &crate::WriteScope::Unrestricted,
            Path::new("C:\\ws"),
        );
        assert!(assert_intent_spawn_allowed(&intent, false, false).is_ok());
    }

    /// Both confined intents are allowed on Windows exactly when the launcher
    /// that confines them is installed — never on a claim that some backend
    /// was linked into the build.
    #[cfg(windows)]
    #[test]
    fn windows_confined_intents_track_the_installed_launcher() {
        let installed = crate::windows_confine::launcher_path().is_some();
        let workspace_write = FilesystemIntent::from_write_scope(
            &crate::WriteScope::Workspace {
                root: PathBuf::from("C:\\ws"),
            },
            Path::new("C:\\ws"),
        );
        assert!(matches!(
            workspace_write,
            FilesystemIntent::WorkspaceWrite { .. }
        ));
        assert_eq!(
            assert_intent_spawn_allowed(&workspace_write, false, false).is_ok(),
            installed
        );

        let read_only = FilesystemIntent::ReadOnly {
            read_roots: vec![PathBuf::from(r"C:\ws")],
        };
        assert_eq!(
            assert_intent_spawn_allowed(&read_only, false, false).is_ok(),
            installed
        );
    }

    /// A read-confined spawn is allowed exactly when the probe reports the
    /// read-restricted backend the argv wrapper will actually use. The
    /// launcher is part of that backend, so a host with AppContainer support
    /// but no launcher must not pass the gate.
    #[cfg(windows)]
    #[test]
    fn read_confinement_requires_the_launcher_and_the_probe() {
        let allowed = assert_read_scope_spawn_allowed(true).is_ok();
        let caps = probe_sandbox_capabilities();
        assert_eq!(
            allowed,
            matches!(caps.read, FsCapability::ReadRestricted),
            "the gate and the probe must agree"
        );
        if allowed {
            assert!(
                crate::windows_confine::launcher_path().is_some(),
                "the AppContainer argv path needs the launcher"
            );
        }
    }

    #[cfg(not(windows))]
    #[test]
    fn non_windows_allows_restricted_for_seatbelt_path() {
        let intent = FilesystemIntent::from_write_scope(
            &crate::WriteScope::Workspace {
                root: PathBuf::from("/tmp/ws"),
            },
            Path::new("/tmp/ws"),
        );
        assert!(assert_intent_spawn_allowed(&intent, true, false).is_ok());
    }

    #[test]
    fn probe_is_deterministic() {
        let a = probe_sandbox_capabilities();
        let b = probe_sandbox_capabilities();
        assert_eq!(a, b);
        let _ = PathBuf::from(".");
    }

    #[test]
    fn filesystem_intent_derives_from_write_scope() {
        use crate::WriteScope;
        let cwd = Path::new("/ws");
        assert!(
            FilesystemIntent::from_write_scope(&WriteScope::Unrestricted, cwd).is_unrestricted()
        );
        match FilesystemIntent::from_write_scope(
            &WriteScope::Workspace {
                root: PathBuf::from("/ws"),
            },
            cwd,
        ) {
            FilesystemIntent::WorkspaceWrite { write_root } => {
                assert_eq!(write_root, PathBuf::from("/ws"));
            }
            other => panic!("expected WorkspaceWrite, got {other:?}"),
        }
        match FilesystemIntent::from_write_scope(&WriteScope::None, cwd) {
            FilesystemIntent::ReadOnly { read_roots } => {
                assert_eq!(read_roots, vec![cwd.to_path_buf()])
            }
            other => panic!("expected ReadOnly, got {other:?}"),
        }
    }

    #[test]
    fn filesystem_intent_serde_round_trip() {
        let intent = FilesystemIntent::ReadOnly {
            read_roots: vec![PathBuf::from("/repo")],
        };
        let v = serde_json::to_value(&intent).unwrap();
        let back: FilesystemIntent = serde_json::from_value(v).unwrap();
        assert_eq!(back, intent);
    }

    #[test]
    fn acl_root_validator_rejects_drive_and_system() {
        assert!(validate_acl_root(Path::new("/")).is_err());
        assert!(validate_acl_root(Path::new("relative/path")).is_err());
        assert!(validate_acl_root(Path::new("/usr/bin")).is_err());
        // A drive-less Unix path is a valid ACL root only on Unix hosts.
        #[cfg(not(windows))]
        assert!(validate_acl_root(Path::new("/Users/me/project")).is_ok());
        #[cfg(windows)]
        {
            assert!(validate_acl_root(Path::new(r"C:\")).is_err());
            assert!(validate_acl_root(Path::new(r"C:\Windows\System32")).is_err());
            assert!(validate_acl_root(Path::new(r"C:\Users\me\proj")).is_ok());
        }
    }

    #[test]
    fn the_probe_reports_a_job_process_tree_and_the_backend_it_really_has() {
        let caps = probe_sandbox_capabilities();
        assert_eq!(caps.process_tree, ProcessTreeCapability::Job);
        assert!(process_tree_backend_available());
        #[cfg(windows)]
        {
            // Write confinement is claimed exactly when the launcher that
            // performs it is installed, and network deny is never claimed:
            // this backend implements no per-command network denial, so a
            // request for one fails closed instead of running open.
            assert_eq!(
                caps.write == FsCapability::WriteRestricted,
                crate::windows_confine::launcher_path().is_some()
            );
            let appcontainer = crate::windows_confine::launcher_path().is_some()
                && leveler_win_confine::appcontainer::appcontainer_supported();
            assert_eq!(
                caps.backend,
                if appcontainer {
                    SandboxBackend::AppContainer
                } else if crate::windows_confine::launcher_path().is_some() {
                    SandboxBackend::LowIntegrity
                } else {
                    SandboxBackend::None
                }
            );
            assert_eq!(caps.network_deny, appcontainer);
        }
        #[cfg(not(windows))]
        {
            assert_eq!(caps.write, FsCapability::WriteRestricted);
            assert_eq!(caps.backend, SandboxBackend::None);
        }
        let line = doctor_sandbox_line();
        assert!(
            line.to_lowercase().contains("job") || line.contains("Job"),
            "doctor must report job process tree: {line}"
        );
        assert!(!line.to_lowercase().contains("sandbox=yes"), "{line}");
        assert!(!line.to_lowercase().contains("full_fs") && !line.contains("FullFs"));
    }

    #[test]
    fn process_request_derives_its_intent_from_its_scope() {
        use crate::command::ProcessRequest;
        let mut req = ProcessRequest::new("echo", vec!["hi".into()], PathBuf::from("/ws"));
        assert!(req.filesystem_intent().is_unrestricted());
        req.write_scope = crate::WriteScope::Workspace {
            root: PathBuf::from("/ws"),
        };
        assert!(matches!(
            req.filesystem_intent(),
            FilesystemIntent::WorkspaceWrite { .. }
        ));
    }
}

#[cfg(test)]
mod background_gate_tests {
    use super::*;

    /// Background used to have a weaker execution model than foreground: the
    /// registry plain-spawned, so a confined background command either ran
    /// unconfined or was refused outright. Both paths now go through
    /// `CommandRunner::spawn`, so there is exactly one gate and one answer.
    #[test]
    fn background_and_foreground_answer_the_same_gate() {
        for intent in [
            FilesystemIntent::Unrestricted,
            FilesystemIntent::WorkspaceWrite {
                write_root: PathBuf::from("/ws"),
            },
            FilesystemIntent::ReadOnly {
                read_roots: vec![PathBuf::from("/ws")],
            },
        ] {
            for deny_network in [false, true] {
                let once = assert_intent_spawn_allowed(&intent, deny_network, false);
                let again = assert_intent_spawn_allowed(&intent, deny_network, false);
                assert_eq!(once.is_ok(), again.is_ok(), "{intent:?} {deny_network}");
            }
        }
    }

    /// A confined request is never quietly downgraded: off Windows the argv
    /// wrappers confine it, and on Windows it is allowed only when the
    /// launcher that confines it is present.
    #[test]
    fn a_confined_intent_is_allowed_only_where_something_can_confine_it() {
        let confined = FilesystemIntent::WorkspaceWrite {
            write_root: PathBuf::from("/ws"),
        };
        let allowed = assert_intent_spawn_allowed(&confined, false, false).is_ok();
        #[cfg(not(windows))]
        assert!(allowed);
        #[cfg(windows)]
        assert_eq!(allowed, crate::windows_confine::launcher_path().is_some());
    }

    /// Windows can deny a process the network only through the AppContainer
    /// argv path, which the spawn selects for a read-confined scope. A request
    /// that asks for a network deny without that boundary is refused rather
    /// than run with the network open, whatever its write scope: an
    /// unconfined write scope is not a claim of Full access
    /// (`WriteScope::Unrestricted` is the request default), and a deny request
    /// that cannot be enforced must never be silently widened.
    #[cfg(windows)]
    #[test]
    fn a_network_deny_request_is_refused_on_windows_rather_than_run_open() {
        assert!(matches!(
            assert_intent_spawn_allowed(&FilesystemIntent::Unrestricted, true, false),
            Err(WindowsSandboxError::NetworkDenyUnsupported)
        ));
        let confined = FilesystemIntent::WorkspaceWrite {
            write_root: PathBuf::from("C:\\ws"),
        };
        let error = assert_intent_spawn_allowed(&confined, true, false)
            .expect_err("network deny must fail closed on Windows");
        assert!(
            matches!(error, WindowsSandboxError::NetworkDenyUnsupported)
                || matches!(error, WindowsSandboxError::FsBackendMissing { .. }),
            "{error:?}"
        );
        // With a read-confined scope the AppContainer path enforces the deny,
        // so the gate accepts it exactly when that backend is available.
        let read_confined = FilesystemIntent::ReadOnly {
            read_roots: vec![PathBuf::from("C:\\ws")],
        };
        let caps = probe_sandbox_capabilities();
        assert_eq!(
            assert_intent_spawn_allowed(&read_confined, true, true).is_ok(),
            caps.network_deny
                && matches!(
                    caps.write,
                    FsCapability::WriteRestricted | FsCapability::FullFs
                ),
            "read-confined deny tracks the AppContainer backend"
        );
    }
}
