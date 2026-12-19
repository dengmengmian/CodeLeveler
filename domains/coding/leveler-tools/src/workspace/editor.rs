//! `WorkspaceEditor` — the one guarded path from a tool to a file on disk.
//!
//! Every mutation a tool makes goes through here: an advisory cross-process
//! lock held across the compare and the rename, a compare-and-swap against the
//! content the caller observed, an unguessable staging name, a
//! capability/descriptor-relative write that a concurrent junction or symlink
//! swap cannot redirect outside the workspace, checkpoint capture for
//! rollback, and a write-scope revalidation taken under the lock.
//!
//! It used to live inside the `replace` tool, which meant the shared commit
//! path was named after one of its callers. Only the owner changed: the
//! semantics, the locking and the platform-specific write paths are the same
//! code (`docs/ARCHITECTURE.md` §18.3 C).

use crate::tool::{ToolContext, ToolError};

/// The guarded editor. Stateless: every call takes the context that carries
/// the workspace, the write scope and the checkpoint.
pub(crate) struct WorkspaceEditor;

/// Outcome of a locked commit. `Stale` and `Rejected` wrote nothing; the caller
/// turns each into the right model-facing message (CAS staleness vs. a path
/// that left the workspace), so every edit tool phrases it identically.
pub(crate) enum Commit {
    Written,
    Stale,
    Rejected(String),
}

// Keep descriptor-relative CAS writes while selecting the filesystem root
// authorized by this exact call. A workspace root cannot address external files.
fn editing_workspace(
    context: &ToolContext,
    resolved: &std::path::Path,
    capability: leveler_coding_grants::Capability,
) -> Result<leveler_execution::Workspace, ToolError> {
    let exact = context
        .execution_workspace()?
        .allows_resource_path(capability, resolved);
    // The effect-oriented Auto's frozen write scope is Unrestricted: the
    // editor must select the filesystem root so an outside absolute path can
    // actually be written. This is NOT `unrestricted_execution`: sensitive and
    // trust-gated paths keep their checks.
    let unrestricted_scope = matches!(
        context.write_scope(),
        leveler_execution::WriteScope::Unrestricted
    );
    if context.policy.unrestricted_execution() || unrestricted_scope || exact {
        // Full canonicalizes through unrestricted_access, so `/` is safe.
        // For the other two, the descriptor path uses O_NOFOLLOW on every
        // component; a root of `/` would fail on a symlinked ancestor such as
        // macOS `/var`. Anchor on the deepest existing ancestor instead: the
        // target's parent when it exists, otherwise the nearest real parent.
        let root = if context.policy.unrestricted_execution() {
            resolved
                .ancestors()
                .last()
                .ok_or_else(|| ToolError::Io("target has no filesystem root".into()))?
        } else {
            resolved
                .parent()
                .filter(|parent| parent.exists())
                .or_else(|| resolved.ancestors().skip(1).find(|parent| parent.exists()))
                .unwrap_or_else(|| std::path::Path::new("/"))
        };
        if context.policy.unrestricted_execution() {
            Ok(leveler_execution::Workspace::new(root)?.with_unrestricted_access(true))
        } else {
            Ok(
                leveler_execution::Workspace::new(root)?.with_resource_bindings(
                    context
                        .policy
                        .resource_grant()
                        .map(|request| request.bindings.clone())
                        .unwrap_or_default(),
                ),
            )
        }
    } else {
        context.execution_workspace()
    }
}

#[cfg(any(unix, windows))]
fn descriptor_resource_authority(
    context: &ToolContext,
    resolved: &std::path::Path,
    capability: leveler_coding_grants::Capability,
) -> Option<leveler_coding_grants::ResourceIdentity> {
    context
        .policy
        .resource_grant()?
        .bindings
        .iter()
        .find_map(|binding| {
            if binding.capability != capability {
                return None;
            }
            match &binding.resource {
                leveler_coding_grants::ResourceIdentity::FilesystemPath {
                    canonical_path, ..
                } if std::path::Path::new(canonical_path) == resolved => {
                    Some(binding.resource.clone())
                }
                _ => None,
            }
        })
}

impl WorkspaceEditor {
    /// Lock the target, verify it still equals `expected`, and atomically replace it
    /// with `replacement`. Returns `Stale` (writing nothing) if the on-disk content
    /// diverged since `expected` was read.
    ///
    /// This is the one commit path every edit tool shares: an advisory
    /// cross-process lock (under the leveler home, never in the workspace) held
    /// across the compare + rename, an unguessable temp name, and — on unix and
    /// Windows — a capability/descriptor-relative write that a concurrent
    /// junction/symlink swap cannot redirect outside the workspace.
    pub(crate) async fn replace(
        context: &ToolContext,
        resolved: &std::path::Path,
        expected: &str,
        replacement: &str,
        allow_redacted_literal: bool,
    ) -> Result<Commit, ToolError> {
        Self::replace_impl(
            context,
            resolved,
            expected,
            replacement,
            allow_redacted_literal,
            false,
        )
        .await
    }

    /// As [`Self::replace`], for a destination the host's secret broker owns.
    /// The credential-file name denylist does not apply; every other write
    /// protection (scope, symlink identity, trust stores) still does.
    pub(crate) async fn replace_secret(
        context: &ToolContext,
        resolved: &std::path::Path,
        expected: &str,
        replacement: &str,
    ) -> Result<Commit, ToolError> {
        Self::replace_impl(context, resolved, expected, replacement, false, true).await
    }

    async fn replace_impl(
        context: &ToolContext,
        resolved: &std::path::Path,
        expected: &str,
        replacement: &str,
        allow_redacted_literal: bool,
        secret: bool,
    ) -> Result<Commit, ToolError> {
        if let Err(message) =
            crate::workspace::ensure_materializable(replacement, allow_redacted_literal)
        {
            return Ok(Commit::Rejected(message));
        }
        let workspace = editing_workspace(
            context,
            resolved,
            leveler_coding_grants::Capability::FilesystemWrite,
        )?;
        let lock_path =
            leveler_project::layout::target_lock_path(&context.execution.environment, resolved);
        #[cfg(any(unix, windows))]
        let journal_path = leveler_project::layout::target_transaction_path(
            &context.execution.environment,
            resolved,
        );
        let lock = tokio::task::spawn_blocking({
            let lock_path = lock_path.clone();
            move || TargetLock::acquire(lock_path)
        })
        .await
        .map_err(|e| ToolError::Io(format!("join file-lock task: {e}")))?
        .map_err(|e| ToolError::Io(format!("lock {}: {e}", lock_path.display())))?;

        let revalidated = if secret {
            workspace.revalidate_secret_write_path(resolved, &context.write_scope())
        } else {
            workspace.revalidate_write_path(resolved, &context.write_scope())
        };
        if let Err(e) = revalidated {
            drop(lock);
            return Ok(Commit::Rejected(e.to_string()));
        }
        #[cfg(not(windows))]
        let unique = unique_temp_name(resolved);
        let committed_permissions: Option<std::fs::Permissions>;
        #[cfg(unix)]
        {
            let root = workspace.root().to_path_buf();
            let root_fd = workspace.root_fd();
            let relative = resolved
                .strip_prefix(&root)
                .map_err(|_| {
                    ToolError::Io(format!(
                        "{} is no longer below workspace",
                        resolved.display()
                    ))
                })?
                .to_path_buf();
            let expected = expected.to_string();
            let replacement = replacement.to_string();
            let resource = descriptor_resource_authority(
                context,
                resolved,
                leveler_coding_grants::Capability::FilesystemWrite,
            );
            let target = resolved.to_path_buf();
            let private = secret;
            let transaction = journal_path.clone();
            let committed = tokio::task::spawn_blocking(move || {
                descriptor_relative_replace(
                    &root_fd,
                    &root,
                    &relative,
                    &unique,
                    &expected,
                    &replacement,
                    resource
                        .as_ref()
                        .map(|resource| (target.as_path(), resource)),
                    private,
                    &transaction,
                )
            })
            .await
            .map_err(|e| ToolError::Io(format!("join descriptor write: {e}")))?
            .map_err(|e| ToolError::Io(format!("descriptor-relative replace: {e}")))?;
            committed_permissions = committed.map(|(permissions, _metadata)| permissions);
        }
        #[cfg(windows)]
        {
            let root = workspace.root().to_path_buf();
            let root_dir = workspace.root_dir();
            let relative = resolved
                .strip_prefix(&root)
                .map_err(|_| ToolError::Io("target left workspace".into()))?
                .to_path_buf();
            let expected = expected.to_string();
            let replacement = replacement.to_string();
            let resource = descriptor_resource_authority(
                context,
                resolved,
                leveler_coding_grants::Capability::FilesystemWrite,
            );
            let target = resolved.to_path_buf();
            let private = secret;
            let journal_path = journal_path.clone();
            committed_permissions = tokio::task::spawn_blocking(
                move || -> std::io::Result<Option<std::fs::Permissions>> {
                    let commit = open_windows_replace_context(&root_dir, &relative)?;
                    if private {
                        windows_capability_replace_secret(
                            commit,
                            &root,
                            &journal_path,
                            &target,
                            &expected,
                            &replacement,
                            resource
                                .as_ref()
                                .map(|resource| (target.as_path(), resource)),
                        )
                    } else {
                        windows_capability_replace(
                            commit,
                            &root,
                            &journal_path,
                            &target,
                            &expected,
                            &replacement,
                            resource
                                .as_ref()
                                .map(|resource| (target.as_path(), resource)),
                        )
                    }
                },
            )
            .await
            .map_err(|e| ToolError::Io(format!("join capability write: {e}")))?
            .map_err(|e| ToolError::Io(format!("capability-relative replace: {e}")))?;
        }
        #[cfg(all(not(unix), not(windows)))]
        {
            let parent = resolved
                .parent()
                .unwrap_or_else(|| std::path::Path::new("."));
            let tmp = parent.join(&unique);
            {
                use tokio::io::AsyncWriteExt;
                let mut f = tokio::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&tmp)
                    .await
                    .map_err(|e| ToolError::Io(format!("create temp {}: {e}", tmp.display())))?;
                f.write_all(replacement.as_bytes())
                    .await
                    .map_err(|e| ToolError::Io(format!("write {}: {e}", tmp.display())))?;
                f.flush()
                    .await
                    .map_err(|e| ToolError::Io(format!("flush {}: {e}", tmp.display())))?;
            }
            let permissions = tokio::fs::symlink_metadata(resolved)
                .await
                .map_err(|e| ToolError::Io(format!("stat {}: {e}", resolved.display())))?
                .permissions();
            match tokio::fs::read_to_string(resolved).await {
                Ok(current) if current == expected => committed_permissions = Some(permissions),
                Ok(_) => {
                    let _ = tokio::fs::remove_file(&tmp).await;
                    committed_permissions = None;
                }
                Err(e) => {
                    let _ = tokio::fs::remove_file(&tmp).await;
                    drop(lock);
                    return Err(ToolError::Io(format!(
                        "re-read {}: {e}",
                        resolved.display()
                    )));
                }
            }
            if committed_permissions.is_some()
                && let Err(e) = tokio::fs::rename(&tmp, resolved).await
            {
                let _ = tokio::fs::remove_file(&tmp).await;
                drop(lock);
                return Err(ToolError::Io(format!(
                    "rename into {}: {e}",
                    resolved.display()
                )));
            }
        }
        drop(lock);
        match committed_permissions {
            Some(permissions) => {
                context.execution.checkpoint.record_captured(
                    resolved,
                    expected.as_bytes().to_vec(),
                    permissions,
                );
                Ok(Commit::Written)
            }
            None => Ok(Commit::Stale),
        }
    }

    /// Atomically create `resolved` only if it is still absent. The staged file is
    /// linked into place with no-overwrite semantics, so an Add/Move destination
    /// created by another writer is reported as [`Commit::Stale`].
    pub(crate) async fn create(
        context: &ToolContext,
        resolved: &std::path::Path,
        content: &str,
        allow_redacted_literal: bool,
    ) -> Result<Commit, ToolError> {
        Self::create_with_permissions(context, resolved, content, None, allow_redacted_literal)
            .await
    }

    /// [`Self::create`] restoring the permissions a rollback captured.
    pub(crate) async fn create_with_permissions(
        context: &ToolContext,
        resolved: &std::path::Path,
        content: &str,
        permissions: Option<std::fs::Permissions>,
        allow_redacted_literal: bool,
    ) -> Result<Commit, ToolError> {
        Self::create_impl(
            context,
            resolved,
            content,
            permissions,
            allow_redacted_literal,
            false,
        )
        .await
    }

    /// As [`Self::create`], for a destination the host's secret broker owns.
    pub(crate) async fn create_secret(
        context: &ToolContext,
        resolved: &std::path::Path,
        content: &str,
        permissions: Option<std::fs::Permissions>,
    ) -> Result<Commit, ToolError> {
        Self::create_impl(context, resolved, content, permissions, false, true).await
    }

    async fn create_impl(
        context: &ToolContext,
        resolved: &std::path::Path,
        content: &str,
        permissions: Option<std::fs::Permissions>,
        allow_redacted_literal: bool,
        secret: bool,
    ) -> Result<Commit, ToolError> {
        if let Err(message) =
            crate::workspace::ensure_materializable(content, allow_redacted_literal)
        {
            return Ok(Commit::Rejected(message));
        }
        #[cfg(not(unix))]
        if let Some(parent) = resolved.parent() {
            tokio::fs::create_dir_all(parent)
                .await
                .map_err(|e| ToolError::Io(format!("mkdir {}: {e}", parent.display())))?;
        }
        let workspace = editing_workspace(
            context,
            resolved,
            leveler_coding_grants::Capability::FilesystemWrite,
        )?;
        let lock_path =
            leveler_project::layout::target_lock_path(&context.execution.environment, resolved);
        let lock = tokio::task::spawn_blocking({
            let lock_path = lock_path.clone();
            move || TargetLock::acquire(lock_path)
        })
        .await
        .map_err(|e| ToolError::Io(format!("join file-lock task: {e}")))?
        .map_err(|e| ToolError::Io(format!("lock {}: {e}", lock_path.display())))?;

        let revalidated = if secret {
            workspace.revalidate_secret_write_path(resolved, &context.write_scope())
        } else {
            workspace.revalidate_write_path(resolved, &context.write_scope())
        };
        if let Err(e) = revalidated {
            drop(lock);
            return Ok(Commit::Rejected(e.to_string()));
        }
        #[cfg(unix)]
        let result: Result<(bool, Option<std::fs::Metadata>), ToolError> = {
            let root = workspace.root().to_path_buf();
            let root_fd = workspace.root_fd();
            let relative = resolved
                .strip_prefix(&root)
                .map_err(|_| {
                    ToolError::Io(format!(
                        "{} is no longer below workspace",
                        resolved.display()
                    ))
                })?
                .to_path_buf();
            let temp_name = unique_temp_name(resolved);
            let content = content.to_string();
            let resource = descriptor_resource_authority(
                context,
                resolved,
                leveler_coding_grants::Capability::FilesystemWrite,
            );
            let target = resolved.to_path_buf();
            tokio::task::spawn_blocking(move || {
                descriptor_relative_create(
                    &root_fd,
                    &relative,
                    &temp_name,
                    &content,
                    permissions,
                    resource
                        .as_ref()
                        .map(|resource| (target.as_path(), resource)),
                )
            })
            .await
            .map_err(|e| ToolError::Io(format!("join descriptor create: {e}")))?
            .map_err(|e| ToolError::Io(format!("descriptor-relative create: {e}")))
            .map(|metadata| (metadata.is_some(), metadata))
        };
        #[cfg(windows)]
        let result: Result<(bool, Option<std::fs::Metadata>), ToolError> = {
            let root = workspace.root().to_path_buf();
            let root_dir = workspace.root_dir();
            let relative = resolved
                .strip_prefix(&root)
                .map_err(|_| ToolError::Io("target left workspace".into()))?
                .to_path_buf();
            let target = resolved.to_path_buf();
            let content = content.to_string();
            let resource = descriptor_resource_authority(
                context,
                resolved,
                leveler_coding_grants::Capability::FilesystemWrite,
            );
            let journal_path = leveler_project::layout::target_transaction_path(
                &context.execution.environment,
                resolved,
            );
            tokio::task::spawn_blocking(
                move || -> std::io::Result<(bool, Option<std::fs::Metadata>)> {
                    let commit = open_windows_replace_context(&root_dir, &relative)?;
                    let created = if secret {
                        windows_capability_create_secret(
                            commit,
                            &root,
                            &journal_path,
                            &target,
                            &content,
                            resource
                                .as_ref()
                                .map(|resource| (target.as_path(), resource)),
                        )?
                    } else {
                        windows_capability_create_plain(
                            commit,
                            &root,
                            &journal_path,
                            &target,
                            &content,
                            permissions,
                        )?
                    };
                    let metadata = created.then(|| std::fs::metadata(&target)).transpose()?;
                    Ok((created, metadata))
                },
            )
            .await
            .map_err(|e| ToolError::Io(format!("join Windows file create: {e}")))?
            .map_err(|e| ToolError::Io(format!("Windows file create: {e}")))
        };
        #[cfg(all(not(unix), not(windows)))]
        let result: Result<(bool, Option<std::fs::Metadata>), ToolError> =
            create_plain_file(resolved, content, permissions).await;
        let outcome = match result {
            Ok((true, _metadata)) => {
                context.execution.checkpoint.record_absent(resolved);
                Ok(Commit::Written)
            }
            Ok((false, _)) => Ok(Commit::Stale),
            Err(e) => Err(e),
        };
        drop(lock);
        outcome
    }
}

/// An unguessable sibling temp name (`.<file>.<uuid>.leveler-tmp`) so two
/// concurrent writers to the same target never collide on the staging file.
#[cfg(not(windows))]
fn unique_temp_name(resolved: &std::path::Path) -> String {
    format!(
        ".{}.{}.leveler-tmp",
        resolved
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("file"),
        leveler_core::new_uuid_string()
    )
}

/// Create a file with the platform's ordinary (non-credential) defaults.
#[cfg(all(not(unix), not(windows)))]
async fn create_plain_file(
    resolved: &std::path::Path,
    content: &str,
    permissions: Option<std::fs::Permissions>,
) -> Result<(bool, Option<std::fs::Metadata>), ToolError> {
    let parent = resolved
        .parent()
        .unwrap_or_else(|| std::path::Path::new("."));
    let tmp = parent.join(unique_temp_name(resolved));
    let write = async {
        use tokio::io::AsyncWriteExt;
        let mut f = tokio::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
            .await
            .map_err(|e| ToolError::Io(format!("create temp {}: {e}", tmp.display())))?;
        f.write_all(content.as_bytes())
            .await
            .map_err(|e| ToolError::Io(format!("write {}: {e}", tmp.display())))?;
        if let Some(permissions) = permissions {
            f.set_permissions(permissions)
                .await
                .map_err(|e| ToolError::Io(format!("chmod {}: {e}", tmp.display())))?;
        }
        f.flush()
            .await
            .map_err(|e| ToolError::Io(format!("flush {}: {e}", tmp.display())))?;
        f.sync_all()
            .await
            .map_err(|e| ToolError::Io(format!("sync {}: {e}", tmp.display())))?;
        match tokio::fs::hard_link(&tmp, resolved).await {
            Ok(()) => Ok(true),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(false),
            Err(e) => Err(ToolError::Io(format!(
                "link into {}: {e}",
                resolved.display()
            ))),
        }
    };
    let result = write.await;
    let _ = tokio::fs::remove_file(&tmp).await;
    result.map(|created| (created, None))
}

/// Windows commit context rooted in directory handles which deny delete
/// sharing. While this value is alive, neither the workspace root nor the
/// target's parent directory can be swapped for a junction/reparse point.
#[cfg(windows)]
struct WindowsReplaceContext {
    parent: cap_std::fs::Dir,
    target_name: std::ffi::OsString,
    relative: std::path::PathBuf,
}

#[cfg(windows)]
fn open_windows_replace_context(
    root: &cap_std::fs::Dir,
    target_relative: &std::path::Path,
) -> std::io::Result<WindowsReplaceContext> {
    let target_name = target_relative
        .file_name()
        .filter(|name| !name.is_empty())
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidInput, "missing file name"))?
        .to_os_string();
    if target_relative
        .components()
        .any(|component| !matches!(component, std::path::Component::Normal(_)))
    {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "non-normal workspace path",
        ));
    }

    let parent = match target_relative.parent() {
        Some(path) if !path.as_os_str().is_empty() => root.open_dir(path)?,
        _ => root.try_clone()?,
    };
    Ok(WindowsReplaceContext {
        parent,
        target_name,
        relative: target_relative.to_path_buf(),
    })
}

#[cfg(windows)]
const WINDOWS_ACCESS_READ: u32 = 0x8000_0000;
#[cfg(windows)]
const WINDOWS_ACCESS_WRITE: u32 = 0x4000_0000;
#[cfg(windows)]
const WINDOWS_ACCESS_DELETE: u32 = 0x0001_0000;
#[cfg(windows)]
const WINDOWS_ACCESS_WRITE_DAC: u32 = 0x0004_0000;
#[cfg(windows)]
const WINDOWS_SHARE_READ: u32 = 0x0000_0001;
#[cfg(windows)]
const WINDOWS_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;

/// The transaction record written under the home lock directory before any
/// directory entry changes. It carries paths and content hashes only, never
/// file contents, and is the recovery authority for a process that dies between
/// the target move-aside and the publish.
#[cfg(windows)]
const WINDOWS_TX_FORMAT: &str = "leveler-windows-file-transaction";
#[cfg(windows)]
const WINDOWS_TX_VERSION: u32 = 1;

#[cfg(windows)]
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct WindowsObjectStamp {
    /// Stable incarnation string (`windows:<volume>:<file-id>:<creation-time>`).
    identity: String,
    len: u64,
    sha256: String,
}

#[cfg(windows)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
enum WindowsTransactionOperation {
    Replace,
    Create,
}

#[cfg(windows)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
enum WindowsTransactionPhase {
    Prepared,
    Verified,
}

#[cfg(windows)]
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
struct WindowsFileTransaction {
    format: String,
    version: u32,
    operation: WindowsTransactionOperation,
    root: String,
    relative: String,
    temp_name: String,
    #[serde(default)]
    backup_name: Option<String>,
    parent: String,
    #[serde(default)]
    approved: Option<WindowsObjectStamp>,
    #[serde(default)]
    staged: Option<WindowsObjectStamp>,
    expected_len: u64,
    expected_sha256: String,
    phase: WindowsTransactionPhase,
}

#[cfg(windows)]
#[derive(Debug, Clone, PartialEq, Eq)]
enum WindowsTransactionRecovery {
    Committed,
    RolledBack,
    NoChange,
    Unresolved { reason: String },
}

#[cfg(windows)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WindowsCommitPoint {
    JournalPrepared,
    StagedCreated,
    StagedWritten,
    CommitBoundary,
    BeforeMoveAside,
    MovedAside,
    Published,
    VerifiedJournal,
}

#[cfg(all(test, windows))]
thread_local! {
    static WINDOWS_POINT_HOOK: std::cell::RefCell<Option<Box<dyn FnMut(WindowsCommitPoint)>>> =
        const { std::cell::RefCell::new(None) };
    static WINDOWS_FAIL_JOURNAL_ONCE: std::cell::RefCell<Option<&'static str>> =
        const { std::cell::RefCell::new(None) };
    static WINDOWS_FAIL_STAGING_ONCE: std::cell::RefCell<Option<&'static str>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(windows)]
fn run_windows_point(_point: WindowsCommitPoint) {
    #[cfg(all(test, windows))]
    {
        WINDOWS_POINT_HOOK.with(|slot| {
            if let Some(hook) = slot.borrow_mut().as_mut() {
                hook(_point);
            }
        });
    }
}

#[cfg(windows)]
fn windows_handle_identity(handle: std::os::windows::io::RawHandle) -> std::io::Result<String> {
    let identity = leveler_win_confine::file_object_identity_of_raw_handle(handle)?;
    Ok(format!(
        "windows:{}:{}:{}",
        identity.volume_serial,
        identity.file_id_hex(),
        identity.creation_time
    ))
}

#[cfg(windows)]
fn windows_stamp_bytes(identity: &str, bytes: &[u8]) -> WindowsObjectStamp {
    WindowsObjectStamp {
        identity: identity.to_owned(),
        len: bytes.len() as u64,
        sha256: content_sha256(bytes),
    }
}

#[cfg(windows)]
fn unique_windows_sibling_name(target_name: &std::ffi::OsStr, suffix: &str) -> String {
    format!(
        ".{}.{}.{}",
        target_name.to_string_lossy(),
        leveler_core::new_uuid_string(),
        suffix
    )
}

/// Open the target with write sharing and delete sharing denied. Holding this
/// handle through the commit excludes every external content writer, delete,
/// rename and `ReplaceFileW`; an external writer that already owns the entry
/// makes the open fail with a sharing violation and reports staleness.
#[cfg(windows)]
fn open_windows_target(context: &WindowsReplaceContext) -> std::io::Result<cap_std::fs::File> {
    use cap_std::fs::OpenOptionsExt as _;
    let metadata = context.parent.symlink_metadata(&context.target_name)?;
    if metadata.is_symlink() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            format!(
                "{} is a reparse point; refusing to replace through a link",
                context.target_name.to_string_lossy()
            ),
        ));
    }
    if !metadata.is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!(
                "{} is not a regular file",
                context.target_name.to_string_lossy()
            ),
        ));
    }
    let mut options = cap_std::fs::OpenOptions::new();
    options
        .read(true)
        .access_mode(WINDOWS_ACCESS_READ | WINDOWS_ACCESS_DELETE)
        .share_mode(WINDOWS_SHARE_READ)
        .custom_flags(WINDOWS_FLAG_OPEN_REPARSE_POINT);
    context
        .parent
        .open_with(std::path::Path::new(&context.target_name), &options)
}

/// `Ok(None)` means an external writer currently owns the entry. A sharing
/// violation is a stale write, not an I/O failure.
#[cfg(windows)]
fn open_windows_target_or_stale(
    context: &WindowsReplaceContext,
) -> std::io::Result<Option<cap_std::fs::File>> {
    match open_windows_target(context) {
        Ok(file) => Ok(Some(file)),
        Err(error) if error.raw_os_error() == Some(32) => Ok(None),
        Err(error) => Err(error),
    }
}

#[cfg(windows)]
fn validate_windows_component(value: &str) -> std::io::Result<std::ffi::OsString> {
    if value.is_empty()
        || value == "."
        || value == ".."
        || value
            .chars()
            .any(|ch| matches!(ch, '/' | '\\' | ':' | '\0'))
    {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("invalid single path component in transaction: {value:?}"),
        ));
    }
    Ok(std::ffi::OsString::from(value))
}

#[cfg(windows)]
fn validate_windows_relative(value: &str) -> std::io::Result<std::path::PathBuf> {
    let path = std::path::PathBuf::from(value);
    if value.is_empty()
        || path.is_absolute()
        || path
            .components()
            .any(|component| !matches!(component, std::path::Component::Normal(_)))
    {
        return Err(std::io::Error::other(format!(
            "replace transaction names a non-relative path: {value:?}"
        )));
    }
    for component in path.components() {
        if let std::path::Component::Normal(part) = component {
            validate_windows_component(&part.to_string_lossy())?;
        }
    }
    Ok(path)
}

#[cfg(windows)]
fn write_windows_transaction(
    journal_path: &std::path::Path,
    transaction: &WindowsFileTransaction,
    _stage: &'static str,
) -> std::io::Result<()> {
    use std::io::Write as _;
    #[cfg(all(test, windows))]
    {
        let fail = WINDOWS_FAIL_JOURNAL_ONCE.with(|slot| {
            let mut slot = slot.borrow_mut();
            if slot.as_deref() == Some(_stage) {
                *slot = None;
                true
            } else {
                false
            }
        });
        if fail {
            return Err(std::io::Error::from_raw_os_error(112));
        }
    }
    if let Some(parent) = journal_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let file_name = journal_path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("transaction");
    let temporary = journal_path.with_file_name(format!(
        ".{file_name}.{}.tmp",
        leveler_core::new_uuid_string()
    ));
    let body = serde_json::to_vec(transaction)
        .map_err(|error| std::io::Error::other(format!("encode replace transaction: {error}")))?;
    let write = (|| -> std::io::Result<()> {
        let mut file = leveler_win_confine::create_private_file(&temporary)?;
        file.write_all(&body)?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&temporary, journal_path)?;
        Ok(())
    })();
    if write.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    write
}

#[cfg(windows)]
fn read_windows_transaction(
    journal_path: &std::path::Path,
) -> std::io::Result<WindowsFileTransaction> {
    let body = std::fs::read(journal_path)?;
    let transaction: WindowsFileTransaction = serde_json::from_slice(&body).map_err(|error| {
        std::io::Error::other(format!(
            "corrupt or foreign replace transaction {}: {error}",
            journal_path.display()
        ))
    })?;
    if transaction.format != WINDOWS_TX_FORMAT {
        return Err(std::io::Error::other(format!(
            "replace transaction {} has an unexpected format {:?}",
            journal_path.display(),
            transaction.format
        )));
    }
    if transaction.version != WINDOWS_TX_VERSION {
        return Err(std::io::Error::other(format!(
            "unsupported replace transaction version {} at {}",
            transaction.version,
            journal_path.display()
        )));
    }
    Ok(transaction)
}

#[cfg(windows)]
fn remove_windows_transaction(journal_path: &std::path::Path) -> std::io::Result<()> {
    match std::fs::remove_file(journal_path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

#[cfg(windows)]
fn probe_windows_object(
    parent: &cap_std::fs::Dir,
    name: &std::ffi::OsStr,
) -> std::io::Result<Option<WindowsObjectStamp>> {
    use cap_std::fs::OpenOptionsExt as _;
    use std::io::Read as _;
    use std::os::windows::io::AsRawHandle as _;

    let metadata = match parent.symlink_metadata(std::path::Path::new(name)) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    if metadata.is_symlink() || !metadata.is_file() {
        return Ok(None);
    }
    let mut options = cap_std::fs::OpenOptions::new();
    options
        .read(true)
        .custom_flags(WINDOWS_FLAG_OPEN_REPARSE_POINT);
    let mut file = match parent.open_with(std::path::Path::new(name), &options) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let identity = windows_handle_identity(file.as_raw_handle())?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    Ok(Some(windows_stamp_bytes(&identity, &bytes)))
}

/// Open a recovery sibling with delete access and write/delete sharing denied
/// so the recovery action operates on the exact object it verified.
#[cfg(windows)]
fn open_windows_recovery_handle(
    parent: &cap_std::fs::Dir,
    name: &std::ffi::OsStr,
) -> std::io::Result<Option<cap_std::fs::File>> {
    use cap_std::fs::OpenOptionsExt as _;

    let metadata = match parent.symlink_metadata(std::path::Path::new(name)) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    if metadata.is_symlink() || !metadata.is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            format!(
                "recovery target {} is not a regular file",
                name.to_string_lossy()
            ),
        ));
    }
    let mut options = cap_std::fs::OpenOptions::new();
    options
        .read(true)
        .access_mode(WINDOWS_ACCESS_READ | WINDOWS_ACCESS_DELETE)
        .share_mode(WINDOWS_SHARE_READ)
        .custom_flags(WINDOWS_FLAG_OPEN_REPARSE_POINT);
    match parent.open_with(std::path::Path::new(name), &options) {
        Ok(file) => Ok(Some(file)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

#[cfg(windows)]
fn read_windows_handle_stamp(file: &mut cap_std::fs::File) -> std::io::Result<WindowsObjectStamp> {
    use std::io::{Read as _, Seek as _};
    use std::os::windows::io::AsRawHandle as _;

    file.seek(std::io::SeekFrom::Start(0))?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    let identity = windows_handle_identity(file.as_raw_handle())?;
    Ok(windows_stamp_bytes(&identity, &bytes))
}

#[cfg(windows)]
fn delete_windows_object_matching(
    parent: &cap_std::fs::Dir,
    name: &std::ffi::OsStr,
    expected: &WindowsObjectStamp,
) -> std::io::Result<()> {
    use std::os::windows::io::AsRawHandle as _;

    let Some(mut file) = open_windows_recovery_handle(parent, name)? else {
        return Ok(());
    };
    let actual = read_windows_handle_stamp(&mut file)?;
    if &actual != expected {
        return Err(std::io::Error::other(format!(
            "{} changed before recovery could clean it up; preserving it",
            name.to_string_lossy()
        )));
    }
    leveler_win_confine::delete_file_by_handle(file.as_raw_handle())
}

#[cfg(windows)]
fn restore_windows_backup(
    parent: &cap_std::fs::Dir,
    backup_name: &std::ffi::OsStr,
    target_name: &std::ffi::OsStr,
    expected: &WindowsObjectStamp,
) -> std::io::Result<()> {
    use std::os::windows::io::AsRawHandle as _;

    let Some(mut file) = open_windows_recovery_handle(parent, backup_name)? else {
        return Err(std::io::Error::other(format!(
            "the displaced object {} is missing; nothing was restored",
            backup_name.to_string_lossy()
        )));
    };
    let actual = read_windows_handle_stamp(&mut file)?;
    if &actual != expected {
        return Err(std::io::Error::other(format!(
            "the displaced object {} no longer matches the approved content; nothing was restored",
            backup_name.to_string_lossy()
        )));
    }
    leveler_win_confine::rename_file_by_handle(
        parent.as_raw_handle(),
        file.as_raw_handle(),
        target_name,
        false,
    )
}

#[cfg(windows)]
enum WindowsStagedFile {
    Plain(cap_std::fs::File),
    Private(std::fs::File),
}

#[cfg(windows)]
impl WindowsStagedFile {
    fn raw_handle(&self) -> std::os::windows::io::RawHandle {
        use std::os::windows::io::AsRawHandle as _;
        match self {
            Self::Plain(file) => file.as_raw_handle(),
            Self::Private(file) => file.as_raw_handle(),
        }
    }

    fn write_all(&mut self, bytes: &[u8]) -> std::io::Result<()> {
        use std::io::Write as _;
        match self {
            Self::Plain(file) => file.write_all(bytes),
            Self::Private(file) => file.write_all(bytes),
        }
    }

    fn sync_all(&self) -> std::io::Result<()> {
        match self {
            Self::Plain(file) => file.sync_all(),
            Self::Private(file) => file.sync_all(),
        }
    }
}

#[cfg(windows)]
fn create_windows_plain_staged(
    parent: &cap_std::fs::Dir,
    name: &std::ffi::OsStr,
) -> std::io::Result<cap_std::fs::File> {
    use cap_std::fs::OpenOptionsExt as _;
    let mut options = cap_std::fs::OpenOptions::new();
    options
        .read(true)
        .write(true)
        .create_new(true)
        .access_mode(
            WINDOWS_ACCESS_READ
                | WINDOWS_ACCESS_WRITE
                | WINDOWS_ACCESS_DELETE
                | WINDOWS_ACCESS_WRITE_DAC,
        )
        .share_mode(WINDOWS_SHARE_READ);
    parent.open_with(std::path::Path::new(name), &options)
}

#[cfg(windows)]
fn create_windows_private_staged(
    target_path: &std::path::Path,
    name: &std::ffi::OsStr,
) -> std::io::Result<std::fs::File> {
    let parent = target_path
        .parent()
        .unwrap_or_else(|| std::path::Path::new("."));
    leveler_win_confine::create_private_file_for_replace(&parent.join(name))
}

#[cfg(windows)]
fn windows_tx_target_path(transaction: &WindowsFileTransaction) -> std::path::PathBuf {
    std::path::Path::new(&transaction.root).join(&transaction.relative)
}

#[cfg(windows)]
fn windows_tx_sibling_path(transaction: &WindowsFileTransaction, name: &str) -> std::path::PathBuf {
    windows_tx_target_path(transaction).with_file_name(name)
}

/// Compare the volume + file-id prefix of two identities. Windows file
/// system tunneling can rewrite the creation time of a staged object when it
/// is renamed into a name a file held moments earlier, so the creation time is
/// not stable across our own publish rename; the volume + file id still name
/// the exact same object.
#[cfg(windows)]
fn same_windows_file_id(left: &str, right: &str) -> bool {
    fn prefix(value: &str) -> Option<(&str, &str)> {
        let mut parts = value.split(':');
        match (parts.next(), parts.next(), parts.next()) {
            (Some("windows"), Some(volume), Some(file_id)) => Some((volume, file_id)),
            _ => None,
        }
    }
    match (prefix(left), prefix(right)) {
        (Some(left), Some(right)) => left == right,
        _ => false,
    }
}

#[cfg(windows)]
fn stage_matches_transaction(
    stamp: &WindowsObjectStamp,
    transaction: &WindowsFileTransaction,
) -> bool {
    match &transaction.staged {
        Some(staged) => {
            same_windows_file_id(&stamp.identity, &staged.identity)
                && stamp.len == staged.len
                && stamp.sha256 == staged.sha256
        }
        None => stage_content_matches(stamp, transaction),
    }
}

#[cfg(windows)]
fn stage_identity_matches(
    stamp: &WindowsObjectStamp,
    transaction: &WindowsFileTransaction,
) -> bool {
    match &transaction.staged {
        Some(staged) => same_windows_file_id(&stamp.identity, &staged.identity),
        None => false,
    }
}

#[cfg(windows)]
fn stage_content_matches(stamp: &WindowsObjectStamp, transaction: &WindowsFileTransaction) -> bool {
    stamp.len == transaction.expected_len && stamp.sha256 == transaction.expected_sha256
}

#[cfg(windows)]
fn temp_is_ours(stamp: &WindowsObjectStamp, transaction: &WindowsFileTransaction) -> bool {
    stage_identity_matches(stamp, transaction)
        || stage_matches_transaction(stamp, transaction)
        || (transaction.staged.is_none() && stamp.len == 0)
}

#[cfg(windows)]
fn recover_windows_transaction_with_parent(
    parent: &cap_std::fs::Dir,
    target_name: &std::ffi::OsStr,
    journal_path: &std::path::Path,
) -> std::io::Result<WindowsTransactionRecovery> {
    use std::os::windows::io::AsRawHandle as _;

    let transaction = read_windows_transaction(journal_path)?;
    let relative = validate_windows_relative(&transaction.relative)?;
    let expected_name = relative
        .file_name()
        .ok_or_else(|| std::io::Error::other("replace transaction has no file name"))?
        .to_os_string();
    if expected_name != target_name {
        return Err(std::io::Error::other(format!(
            "replace transaction {} does not belong to this target",
            journal_path.display()
        )));
    }
    let declared_parent = transaction.parent.clone();
    let actual_parent = windows_handle_identity(parent.as_raw_handle())?;
    if actual_parent != declared_parent {
        return Err(std::io::Error::other(format!(
            "replace transaction {} was recorded for a different parent directory \
             (the workspace parent was renamed or replaced); the record is kept and \
             neither directory was modified",
            journal_path.display()
        )));
    }
    let temp_name = validate_windows_component(&transaction.temp_name)?;
    let backup_name = match &transaction.backup_name {
        Some(name) => Some(validate_windows_component(name)?),
        None => None,
    };
    let target = probe_windows_object(parent, target_name)?;
    let temp = probe_windows_object(parent, &temp_name)?;
    let backup = match &backup_name {
        Some(name) => probe_windows_object(parent, name)?,
        None => None,
    };
    let target_matches_staged = target
        .as_ref()
        .is_some_and(|stamp| stage_matches_transaction(stamp, &transaction));
    let backup_matches_approved = match (&transaction.approved, &backup) {
        (Some(approved), Some(backup)) => backup == approved,
        _ => false,
    };
    let target_matches_approved = match (&transaction.approved, &target) {
        (Some(approved), Some(target)) => target == approved,
        _ => false,
    };
    let target_path = windows_tx_target_path(&transaction);
    let temp_path = windows_tx_sibling_path(&transaction, &transaction.temp_name);
    let backup_path = transaction
        .backup_name
        .as_deref()
        .map(|name| windows_tx_sibling_path(&transaction, name));

    match transaction.operation {
        WindowsTransactionOperation::Replace => {
            let Some(approved) = transaction.approved.as_ref() else {
                return Ok(WindowsTransactionRecovery::Unresolved {
                    reason: format!(
                        "replace transaction {} has no approved object stamp; the record is kept",
                        journal_path.display()
                    ),
                });
            };
            let Some(backup_name) = backup_name.as_deref() else {
                return Ok(WindowsTransactionRecovery::Unresolved {
                    reason: format!(
                        "replace transaction {} has no backup name; the record is kept",
                        journal_path.display()
                    ),
                });
            };
            let backup_display = backup_path
                .as_ref()
                .map(|path| path.display().to_string())
                .unwrap_or_else(|| transaction.backup_name.clone().unwrap_or_default());

            if transaction.phase == WindowsTransactionPhase::Verified {
                if target_matches_staged {
                    if backup_matches_approved {
                        delete_windows_object_matching(parent, backup_name, approved)?;
                    }
                    remove_windows_transaction(journal_path)?;
                    return Ok(WindowsTransactionRecovery::Committed);
                }
                remove_windows_transaction(journal_path)?;
                return Err(std::io::Error::other(format!(
                    "replace transaction {} was verified, but the target {} no longer holds \
                     the staged replacement (another writer changed it after the crash). \
                     Nothing was overwritten or deleted; the pivot at {} and any backup at {} \
                     were preserved",
                    journal_path.display(),
                    target_path.display(),
                    temp_path.display(),
                    backup_display
                )));
            }

            if target_matches_staged {
                if backup_matches_approved {
                    delete_windows_object_matching(parent, backup_name, approved)?;
                    remove_windows_transaction(journal_path)?;
                    return Ok(WindowsTransactionRecovery::Committed);
                }
                if backup.is_none() {
                    return Ok(WindowsTransactionRecovery::Unresolved {
                        reason: format!(
                            "replace transaction {} has an unknown result: {} equals the staged \
                             replacement, but the object displaced by the commit is missing, so \
                             the previous content cannot be verified. No commit is claimed and \
                             the record is kept. Inspect {}; if the current content is what you \
                             want, remove {} to accept it and unblock the file; otherwise restore \
                             your own copy first",
                            journal_path.display(),
                            target_path.display(),
                            target_path.display(),
                            journal_path.display()
                        ),
                    });
                }
                return Ok(WindowsTransactionRecovery::Unresolved {
                    reason: format!(
                        "replace transaction {} has an inconsistent backup at {}; the target \
                         matches the staged replacement but the displaced object cannot be \
                         verified. Nothing was modified; the record is kept at {} for an \
                         explicit decision",
                        journal_path.display(),
                        backup_display,
                        journal_path.display()
                    ),
                });
            }

            if target_matches_approved {
                if let Some(backup_stamp) = backup.as_ref() {
                    if backup_stamp == approved {
                        remove_windows_transaction(journal_path)?;
                        return Ok(WindowsTransactionRecovery::NoChange);
                    }
                    remove_windows_transaction(journal_path)?;
                    return Err(std::io::Error::other(format!(
                        "replace transaction {} found the target unchanged but an unexpected \
                         object at the backup name {}; both were preserved",
                        journal_path.display(),
                        backup_display
                    )));
                }
                if let Some(temp_stamp) = temp.as_ref() {
                    if temp_is_ours(temp_stamp, &transaction) {
                        delete_windows_object_matching(parent, &temp_name, temp_stamp)?;
                        remove_windows_transaction(journal_path)?;
                        return Ok(WindowsTransactionRecovery::NoChange);
                    }
                    return Ok(WindowsTransactionRecovery::Unresolved {
                        reason: format!(
                            "replace transaction {} found the staged file {} modified before \
                             the move-aside; the target {} is unchanged and the record is kept \
                             at {} for an explicit decision",
                            journal_path.display(),
                            temp_path.display(),
                            target_path.display(),
                            journal_path.display()
                        ),
                    });
                }
                remove_windows_transaction(journal_path)?;
                return Ok(WindowsTransactionRecovery::NoChange);
            }

            if target.is_none() {
                if backup_matches_approved {
                    if let Some(temp_stamp) = temp.as_ref()
                        && !stage_matches_transaction(temp_stamp, &transaction)
                    {
                        restore_windows_backup(parent, backup_name, target_name, approved)?;
                        remove_windows_transaction(journal_path)?;
                        return Err(std::io::Error::other(format!(
                            "replace transaction {} restored the approved target and \
                             preserved the modified staging file at {}",
                            journal_path.display(),
                            temp_path.display()
                        )));
                    }
                    restore_windows_backup(parent, backup_name, target_name, approved)?;
                    if let Some(temp_stamp) = temp.as_ref() {
                        delete_windows_object_matching(parent, &temp_name, temp_stamp)?;
                    }
                    remove_windows_transaction(journal_path)?;
                    return Ok(WindowsTransactionRecovery::RolledBack);
                }
                if backup.is_none() {
                    return Ok(WindowsTransactionRecovery::Unresolved {
                        reason: format!(
                            "replace transaction {} is missing both the target {} and its \
                             displaced backup: the approved original cannot be verified and \
                             nothing was modified. The staging file is at {}. The record is kept \
                             at {} for an explicit decision",
                            journal_path.display(),
                            target_path.display(),
                            temp_path.display(),
                            journal_path.display()
                        ),
                    });
                }
                return Ok(WindowsTransactionRecovery::Unresolved {
                    reason: format!(
                        "replace transaction {} found neither target nor a verified displaced \
                         object (backup at {} does not match the approved content); nothing was \
                         modified and the record is kept at {} for an explicit decision",
                        journal_path.display(),
                        backup_display,
                        journal_path.display()
                    ),
                });
            }

            // A different object now owns the target path.
            let preserved = format!(
                "replace transaction {} found another writer's content at {}; it was preserved \
                 untouched",
                journal_path.display(),
                target_path.display()
            );
            if backup_matches_approved {
                return Ok(WindowsTransactionRecovery::Unresolved {
                    reason: format!(
                        "{preserved}. The approved original is preserved at {}; the staging \
                         file is at {}. Nothing was overwritten; decide which object belongs at \
                         the target and remove {} once resolved",
                        backup_display,
                        temp_path.display(),
                        journal_path.display()
                    ),
                });
            }
            if let Some(temp_stamp) = temp.as_ref()
                && temp_is_ours(temp_stamp, &transaction)
            {
                delete_windows_object_matching(parent, &temp_name, temp_stamp)?;
            }
            remove_windows_transaction(journal_path)?;
            Err(std::io::Error::other(format!(
                "{preserved}; the transaction had no remaining recoverable original and its \
                 staged file was cleaned up"
            )))
        }
        WindowsTransactionOperation::Create => {
            if transaction.approved.is_some() || backup.is_some() || backup_name.is_some() {
                return Ok(WindowsTransactionRecovery::Unresolved {
                    reason: format!(
                        "create transaction {} carries replace fields; the record is kept",
                        journal_path.display()
                    ),
                });
            }
            if transaction.phase == WindowsTransactionPhase::Verified {
                if target_matches_staged {
                    if let Some(temp_stamp) = temp.as_ref()
                        && stage_matches_transaction(temp_stamp, &transaction)
                    {
                        delete_windows_object_matching(parent, &temp_name, temp_stamp)?;
                    }
                    remove_windows_transaction(journal_path)?;
                    return Ok(WindowsTransactionRecovery::Committed);
                }
                remove_windows_transaction(journal_path)?;
                return Err(std::io::Error::other(format!(
                    "create transaction {} was verified, but {} no longer holds the staged \
                     file (another writer changed or removed it). Nothing was overwritten; \
                     the staging file {} was preserved",
                    journal_path.display(),
                    target_path.display(),
                    temp_path.display()
                )));
            }
            if target_matches_staged {
                if let Some(temp_stamp) = temp.as_ref()
                    && stage_matches_transaction(temp_stamp, &transaction)
                {
                    delete_windows_object_matching(parent, &temp_name, temp_stamp)?;
                }
                remove_windows_transaction(journal_path)?;
                return Ok(WindowsTransactionRecovery::Committed);
            }
            if target.is_none() {
                if let Some(temp_stamp) = temp.as_ref() {
                    if temp_is_ours(temp_stamp, &transaction) {
                        delete_windows_object_matching(parent, &temp_name, temp_stamp)?;
                        remove_windows_transaction(journal_path)?;
                        return Ok(WindowsTransactionRecovery::NoChange);
                    }
                    return Ok(WindowsTransactionRecovery::Unresolved {
                        reason: format!(
                            "create transaction {} found the staging file {} modified before \
                             publication; the record is kept at {} for an explicit decision",
                            journal_path.display(),
                            temp_path.display(),
                            journal_path.display()
                        ),
                    });
                }
                remove_windows_transaction(journal_path)?;
                return Ok(WindowsTransactionRecovery::NoChange);
            }
            // A different object owns the target path.
            if let Some(temp_stamp) = temp.as_ref()
                && temp_is_ours(temp_stamp, &transaction)
            {
                delete_windows_object_matching(parent, &temp_name, temp_stamp)?;
            }
            remove_windows_transaction(journal_path)?;
            Err(std::io::Error::other(format!(
                "create transaction {} found another writer's content at {}; it was preserved \
                 untouched and the create was not applied",
                journal_path.display(),
                target_path.display()
            )))
        }
    }
}

#[cfg(windows)]
fn recover_windows_transaction_file(
    journal_path: &std::path::Path,
) -> std::io::Result<WindowsTransactionRecovery> {
    if !journal_path.exists() {
        return Ok(WindowsTransactionRecovery::NoChange);
    }
    let transaction = read_windows_transaction(journal_path)?;
    let relative = validate_windows_relative(&transaction.relative)?;
    let target_name = relative
        .file_name()
        .ok_or_else(|| std::io::Error::other("replace transaction has no file name"))?
        .to_os_string();
    let root = std::path::PathBuf::from(&transaction.root);
    if !root.is_absolute() {
        return Err(std::io::Error::other(format!(
            "replace transaction {} names a non-absolute root",
            journal_path.display()
        )));
    }
    let root_dir = cap_std::fs::Dir::open_ambient_dir(&root, cap_std::ambient_authority())?;
    let parent = match relative.parent() {
        Some(path) if !path.as_os_str().is_empty() => root_dir.open_dir(path)?,
        _ => root_dir,
    };
    recover_windows_transaction_with_parent(&parent, &target_name, journal_path)
}

/// Recover Windows pending file transactions left by an unclean exit. Each
/// record is processed under its target lock, so repeated or concurrent
/// recovery is idempotent. Records whose evidence is contradictory are kept
/// and reported instead of being resolved from content similarity.
#[cfg(windows)]
pub fn recover_pending_file_transactions(
    environment: &leveler_core::EnvSnapshot,
) -> PendingFileRecovery {
    let mut outcome = PendingFileRecovery::default();
    let home = leveler_core::LevelerHome::resolve(environment);
    let Ok(entries) = std::fs::read_dir(home.locks_dir()) else {
        return outcome;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|extension| extension.to_str()) != Some("txn") {
            continue;
        }
        let lock_path = path.with_extension("lock");
        let result = (|| -> std::io::Result<WindowsTransactionRecovery> {
            let _lock = TargetLock::acquire(lock_path)?;
            recover_windows_transaction_file(&path)
        })();
        match result {
            Ok(WindowsTransactionRecovery::Committed) => {
                outcome.recovered += 1;
                outcome.committed += 1;
            }
            Ok(WindowsTransactionRecovery::RolledBack) => {
                outcome.recovered += 1;
                outcome.rolled_back += 1;
            }
            Ok(WindowsTransactionRecovery::NoChange) => outcome.recovered += 1,
            Ok(WindowsTransactionRecovery::Unresolved { reason }) => {
                outcome.unresolved += 1;
                outcome.failures.push(reason);
            }
            Err(error) => outcome
                .failures
                .push(format!("{}: {error}", path.display())),
        }
    }
    outcome
}

#[cfg(windows)]
fn recover_windows_pending_for_live_target(
    context: &WindowsReplaceContext,
    journal_path: &std::path::Path,
) -> std::io::Result<()> {
    if !journal_path.exists() {
        return Ok(());
    }
    match recover_windows_transaction_with_parent(
        &context.parent,
        &context.target_name,
        journal_path,
    )? {
        WindowsTransactionRecovery::Unresolved { reason } => Err(std::io::Error::other(reason)),
        WindowsTransactionRecovery::Committed
        | WindowsTransactionRecovery::RolledBack
        | WindowsTransactionRecovery::NoChange => Ok(()),
    }
}

#[cfg(windows)]
fn write_windows_staged_content(
    staged: &mut WindowsStagedFile,
    content: &str,
    private: bool,
    cap_permissions: &cap_std::fs::Permissions,
    std_permissions: &std::fs::Permissions,
) -> std::io::Result<()> {
    #[cfg(all(test, windows))]
    {
        let fail = WINDOWS_FAIL_STAGING_ONCE.with(|slot| {
            let mut slot = slot.borrow_mut();
            if slot.as_deref() == Some("write") {
                *slot = None;
                true
            } else {
                false
            }
        });
        if fail {
            return Err(std::io::Error::from_raw_os_error(112));
        }
    }
    staged.write_all(content.as_bytes())?;
    match staged {
        WindowsStagedFile::Plain(file) => {
            file.set_permissions(cap_permissions.clone())?;
        }
        WindowsStagedFile::Private(file) => {
            file.set_permissions(std_permissions.clone())?;
        }
    }
    #[cfg(all(test, windows))]
    {
        let fail = WINDOWS_FAIL_STAGING_ONCE.with(|slot| {
            let mut slot = slot.borrow_mut();
            if slot.as_deref() == Some("sync") {
                *slot = None;
                true
            } else {
                false
            }
        });
        if fail {
            return Err(std::io::Error::from_raw_os_error(112));
        }
    }
    let _ = private;
    staged.sync_all()
}

#[cfg(windows)]
fn discard_windows_staged(
    staged: &mut Option<WindowsStagedFile>,
    journal_path: &std::path::Path,
    remove_journal: bool,
) {
    if let Some(file) = staged.take() {
        let _ = leveler_win_confine::delete_file_by_handle(file.raw_handle());
    }
    if remove_journal {
        let _ = remove_windows_transaction(journal_path);
    }
}

/// Replace a file through a durable Windows transaction.
///
/// The verified target is held open with write/delete sharing denied for the
/// whole commit, so no external writer, delete, rename or `ReplaceFileW` can
/// swap the directory entry between verification and publication. Because
/// Windows has no atomic directory-entry compare-and-swap, the commit moves the
/// verified target by handle to an unguessable sibling, publishes the staged
/// file into the now-free name with no-overwrite semantics, verifies both
/// objects, persists a Verified decision, and only then removes the displaced
/// object. A crash at any step is classified by the durable record and the
/// surviving object identities, never by content similarity alone.
#[cfg(windows)]
fn windows_replace_transaction(
    context: WindowsReplaceContext,
    root: &std::path::Path,
    journal_path: &std::path::Path,
    target_path: &std::path::Path,
    expected: &str,
    replacement: &str,
    authorization: Option<(&std::path::Path, &leveler_coding_grants::ResourceIdentity)>,
    private: bool,
) -> std::io::Result<Option<std::fs::Permissions>> {
    use std::io::{Read as _, Seek as _};
    use std::os::windows::io::AsRawHandle as _;

    recover_windows_pending_for_live_target(&context, journal_path)?;

    let mut target_handle = match open_windows_target_or_stale(&context) {
        Ok(Some(file)) => Some(file),
        Ok(None) => return Ok(None),
        Err(error) if private && error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(None);
        }
        Err(error) => return Err(error),
    };
    let target = target_handle.as_mut().expect("target handle present");
    verify_windows_resource_identity(target, authorization)?;
    let cap_permissions = target.metadata()?.permissions();
    let readonly = cap_permissions.readonly();
    let std_permissions = windows_std_permissions_matching(readonly)?;
    let mut current = String::new();
    target.read_to_string(&mut current)?;
    if current != expected {
        return Ok(None);
    }
    let approved_identity = windows_handle_identity(target.as_raw_handle())?;
    let approved = windows_stamp_bytes(&approved_identity, expected.as_bytes());

    if private {
        // Fail closed: the destination may already contain a credential. The
        // held handle pins the entry, so the path-based DACL call cannot name a
        // different object.
        leveler_win_confine::secure_private_file(target_path)?;
    }

    let temp_name = unique_windows_sibling_name(&context.target_name, "leveler-tmp");
    let backup_name = unique_windows_sibling_name(&context.target_name, "leveler-bak");
    let mut transaction = WindowsFileTransaction {
        format: WINDOWS_TX_FORMAT.to_string(),
        version: WINDOWS_TX_VERSION,
        operation: WindowsTransactionOperation::Replace,
        root: root.to_string_lossy().into_owned(),
        relative: context.relative.to_string_lossy().into_owned(),
        temp_name: temp_name.clone(),
        backup_name: Some(backup_name.clone()),
        parent: windows_handle_identity(context.parent.as_raw_handle())?,
        approved: Some(approved.clone()),
        staged: None,
        expected_len: replacement.len() as u64,
        expected_sha256: content_sha256(replacement.as_bytes()),
        phase: WindowsTransactionPhase::Prepared,
    };
    write_windows_transaction(journal_path, &transaction, "prepared")?;
    let mut journal_present = true;
    run_windows_point(WindowsCommitPoint::JournalPrepared);

    let mut staged: Option<WindowsStagedFile> = None;
    let mut moved_aside = false;
    let mut published = false;

    let attempt: std::io::Result<Option<std::fs::Permissions>> = (|| {
        let created = if private {
            create_windows_private_staged(target_path, std::ffi::OsStr::new(&temp_name))
                .map(WindowsStagedFile::Private)?
        } else {
            create_windows_plain_staged(&context.parent, std::ffi::OsStr::new(&temp_name))
                .map(WindowsStagedFile::Plain)?
        };
        let staged_identity = windows_handle_identity(created.raw_handle())?;
        transaction.staged = Some(windows_stamp_bytes(&staged_identity, b""));
        staged = Some(created);
        write_windows_transaction(journal_path, &transaction, "created")?;
        run_windows_point(WindowsCommitPoint::StagedCreated);

        write_windows_staged_content(
            staged.as_mut().expect("staged file"),
            replacement,
            private,
            &cap_permissions,
            &std_permissions,
        )?;
        transaction.staged = Some(WindowsObjectStamp {
            identity: staged_identity,
            len: transaction.expected_len,
            sha256: transaction.expected_sha256.clone(),
        });
        write_windows_transaction(journal_path, &transaction, "staged")?;
        run_windows_point(WindowsCommitPoint::StagedWritten);

        run_windows_commit_barrier();
        run_windows_point(WindowsCommitPoint::CommitBoundary);

        // Final verification through the held, deny-write/deny-delete handle:
        // nobody could have changed the bytes or entry while it was held, and
        // a readonly attribute change is a stale/conflict fact instead of
        // something silently overwritten.
        let target = target_handle.as_mut().expect("target handle");
        target.seek(std::io::SeekFrom::Start(0))?;
        let mut verified_content = String::new();
        target.read_to_string(&mut verified_content)?;
        if verified_content != expected {
            discard_windows_staged(&mut staged, journal_path, journal_present);
            journal_present = false;
            return Ok(None);
        }
        if target.metadata()?.permissions().readonly() != readonly {
            discard_windows_staged(&mut staged, journal_path, journal_present);
            journal_present = false;
            return Ok(None);
        }
        verify_windows_resource_identity(target, authorization)?;

        if !private {
            leveler_win_confine::copy_file_dacl(
                target.as_raw_handle(),
                staged.as_ref().expect("staged file").raw_handle(),
            )?;
        }
        run_windows_point(WindowsCommitPoint::BeforeMoveAside);

        leveler_win_confine::rename_file_by_handle(
            context.parent.as_raw_handle(),
            target_handle
                .as_ref()
                .expect("target handle")
                .as_raw_handle(),
            std::ffi::OsStr::new(&backup_name),
            false,
        )?;
        moved_aside = true;
        run_windows_point(WindowsCommitPoint::MovedAside);

        // Verify the object that actually left the target name is the approved
        // one. The held handle cannot have been changed by another writer, so
        // this re-establishes content and attributes from the object itself.
        let target = target_handle.as_mut().expect("target handle");
        target.seek(std::io::SeekFrom::Start(0))?;
        let mut displaced = String::new();
        target.read_to_string(&mut displaced)?;
        if displaced != expected || target.metadata()?.permissions().readonly() != readonly {
            return Err(std::io::Error::other(
                "the displaced target no longer matches the approved content or attributes",
            ));
        }
        if !private {
            leveler_win_confine::copy_file_dacl(
                target.as_raw_handle(),
                staged.as_ref().expect("staged file").raw_handle(),
            )?;
        }

        match leveler_win_confine::rename_file_by_handle(
            context.parent.as_raw_handle(),
            staged.as_ref().expect("staged file").raw_handle(),
            &context.target_name,
            false,
        ) {
            Ok(()) => {
                published = true;
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                return Err(std::io::Error::other(format!(
                    "another writer created {} while the commit was in progress; the approved \
                     original is preserved at {} and the pending replace record is kept at {}",
                    target_path.display(),
                    windows_tx_sibling_path(&transaction, &backup_name).display(),
                    journal_path.display()
                )));
            }
            Err(error) => return Err(error),
        }
        run_windows_point(WindowsCommitPoint::Published);

        // Persist the verified decision before cleanup. A crash after this
        // point is a committed transaction and recovery need not re-derive it
        // from a displaced object that may already be gone.
        transaction.phase = WindowsTransactionPhase::Verified;
        write_windows_transaction(journal_path, &transaction, "verified")?;
        run_windows_point(WindowsCommitPoint::VerifiedJournal);

        let target = target_handle.as_ref().expect("target handle");
        leveler_win_confine::delete_file_by_handle(target.as_raw_handle())?;
        drop(target_handle.take());
        drop(staged.take());
        remove_windows_transaction(journal_path)?;
        journal_present = false;
        Ok(Some(std_permissions.clone()))
    })();

    match attempt {
        Ok(Some(permissions)) => {
            if private {
                ensure_private_credential_file(target_path)?;
            }
            Ok(Some(permissions))
        }
        Ok(None) => {
            discard_windows_staged(&mut staged, journal_path, journal_present);
            Ok(None)
        }
        Err(error) => {
            if published {
                // The staged object is live at the target. Leave the target,
                // backup and journal for recovery; dropping the handles does
                // not delete anything.
                drop(staged.take());
                drop(target_handle.take());
                return Err(error);
            }
            if moved_aside {
                let restored = match target_handle.as_ref() {
                    Some(target) => leveler_win_confine::rename_file_by_handle(
                        context.parent.as_raw_handle(),
                        target.as_raw_handle(),
                        &context.target_name,
                        false,
                    ),
                    None => Err(std::io::Error::other("missing displaced handle")),
                };
                match restored {
                    Ok(()) => {
                        drop(target_handle.take());
                        discard_windows_staged(&mut staged, journal_path, journal_present);
                        Err(error)
                    }
                    Err(rollback_error) => {
                        // Preserve the displaced original and the journal; our
                        // own staged temp is safe to discard by its open handle.
                        if let Some(file) = staged.take() {
                            let _ = leveler_win_confine::delete_file_by_handle(file.raw_handle());
                        }
                        drop(target_handle.take());
                        Err(std::io::Error::other(format!(
                            "{error}; rollback could not restore the target: {rollback_error}; \
                             the approved original is preserved at {} and the pending replace \
                             record is kept at {}",
                            windows_tx_sibling_path(&transaction, &backup_name).display(),
                            journal_path.display()
                        )))
                    }
                }
            } else {
                discard_windows_staged(&mut staged, journal_path, journal_present);
                Err(error)
            }
        }
    }
}

#[cfg(windows)]
fn windows_capability_replace(
    context: WindowsReplaceContext,
    root: &std::path::Path,
    journal_path: &std::path::Path,
    target_path: &std::path::Path,
    expected: &str,
    replacement: &str,
    authorization: Option<(&std::path::Path, &leveler_coding_grants::ResourceIdentity)>,
) -> std::io::Result<Option<std::fs::Permissions>> {
    windows_replace_transaction(
        context,
        root,
        journal_path,
        target_path,
        expected,
        replacement,
        authorization,
        false,
    )
}

#[cfg(windows)]
fn windows_capability_replace_secret(
    context: WindowsReplaceContext,
    root: &std::path::Path,
    journal_path: &std::path::Path,
    target_path: &std::path::Path,
    expected: &str,
    replacement: &str,
    authorization: Option<(&std::path::Path, &leveler_coding_grants::ResourceIdentity)>,
) -> std::io::Result<Option<std::fs::Permissions>> {
    windows_replace_transaction(
        context,
        root,
        journal_path,
        target_path,
        expected,
        replacement,
        authorization,
        true,
    )
}

/// Verify a committed credential file's DACL, repairing it once if the
/// platform carried over an unexpected ACE. A file that still fails is an
/// error, never a warning: the caller must not report a protected write.
#[cfg(windows)]
fn ensure_private_credential_file(path: &std::path::Path) -> std::io::Result<()> {
    if leveler_win_confine::verify_private_state_file(path).is_ok() {
        return Ok(());
    }
    leveler_win_confine::secure_private_file(path)?;
    leveler_win_confine::verify_private_state_file(path)
}

/// Create a file through a durable Windows transaction. The staged object is
/// published with no-overwrite handle rename; a concurrent creator wins and
/// the call reports staleness without touching it.
#[cfg(windows)]
fn windows_capability_create(
    context: WindowsReplaceContext,
    root: &std::path::Path,
    journal_path: &std::path::Path,
    target_path: &std::path::Path,
    content: &str,
    permissions: Option<std::fs::Permissions>,
    private: bool,
) -> std::io::Result<bool> {
    use std::os::windows::io::AsRawHandle as _;

    recover_windows_pending_for_live_target(&context, journal_path)?;
    match context.parent.symlink_metadata(&context.target_name) {
        Ok(_) => return Ok(false),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }

    let temp_name = unique_windows_sibling_name(&context.target_name, "leveler-tmp");
    let mut transaction = WindowsFileTransaction {
        format: WINDOWS_TX_FORMAT.to_string(),
        version: WINDOWS_TX_VERSION,
        operation: WindowsTransactionOperation::Create,
        root: root.to_string_lossy().into_owned(),
        relative: context.relative.to_string_lossy().into_owned(),
        temp_name: temp_name.clone(),
        backup_name: None,
        parent: windows_handle_identity(context.parent.as_raw_handle())?,
        approved: None,
        staged: None,
        expected_len: content.len() as u64,
        expected_sha256: content_sha256(content.as_bytes()),
        phase: WindowsTransactionPhase::Prepared,
    };
    write_windows_transaction(journal_path, &transaction, "prepared")?;
    let mut journal_present = true;
    run_windows_point(WindowsCommitPoint::JournalPrepared);

    let mut staged: Option<WindowsStagedFile> = None;
    let mut published = false;
    let attempt: std::io::Result<bool> = (|| {
        let created = if private {
            create_windows_private_staged(target_path, std::ffi::OsStr::new(&temp_name))
                .map(WindowsStagedFile::Private)?
        } else {
            create_windows_plain_staged(&context.parent, std::ffi::OsStr::new(&temp_name))
                .map(WindowsStagedFile::Plain)?
        };
        let staged_identity = windows_handle_identity(created.raw_handle())?;
        transaction.staged = Some(windows_stamp_bytes(&staged_identity, b""));
        staged = Some(created);
        write_windows_transaction(journal_path, &transaction, "created")?;
        run_windows_point(WindowsCommitPoint::StagedCreated);

        let no_cap_permissions =
            cap_std::fs::Permissions::from_std(windows_std_permissions_matching(false)?);
        let staged_permissions = match &permissions {
            Some(std_permissions) => std_permissions.clone(),
            None => windows_std_permissions_matching(false)?,
        };
        let cap_permissions = match &permissions {
            Some(std_permissions) => cap_std::fs::Permissions::from_std(std_permissions.clone()),
            None => no_cap_permissions,
        };
        write_windows_staged_content(
            staged.as_mut().expect("staged file"),
            content,
            private,
            &cap_permissions,
            &staged_permissions,
        )?;
        transaction.staged = Some(WindowsObjectStamp {
            identity: staged_identity,
            len: transaction.expected_len,
            sha256: transaction.expected_sha256.clone(),
        });
        write_windows_transaction(journal_path, &transaction, "staged")?;
        run_windows_point(WindowsCommitPoint::StagedWritten);
        run_windows_point(WindowsCommitPoint::BeforeMoveAside);

        match leveler_win_confine::rename_file_by_handle(
            context.parent.as_raw_handle(),
            staged.as_ref().expect("staged file").raw_handle(),
            &context.target_name,
            false,
        ) {
            Ok(()) => published = true,
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                return Ok(false);
            }
            Err(error) => return Err(error),
        }
        run_windows_point(WindowsCommitPoint::Published);

        transaction.phase = WindowsTransactionPhase::Verified;
        write_windows_transaction(journal_path, &transaction, "verified")?;
        run_windows_point(WindowsCommitPoint::VerifiedJournal);
        drop(staged.take());
        remove_windows_transaction(journal_path)?;
        journal_present = false;
        Ok(true)
    })();

    match attempt {
        Ok(true) => {
            if private {
                ensure_private_credential_file(target_path)?;
            }
            Ok(true)
        }
        Ok(false) => {
            if published {
                // Should not happen: a published create returns Ok(true).
                drop(staged.take());
                return Err(std::io::Error::other(
                    "create transaction state became inconsistent after publication",
                ));
            }
            discard_windows_staged(&mut staged, journal_path, journal_present);
            Ok(false)
        }
        Err(error) => {
            if published {
                drop(staged.take());
                return Err(error);
            }
            if transaction.staged.is_some() {
                // The transaction remains for recovery only when the staged
                // file could not be cleaned up.
                let removed = staged
                    .take()
                    .map(|file| leveler_win_confine::delete_file_by_handle(file.raw_handle()));
                let staged_gone = removed.is_none() || removed.is_some_and(|result| result.is_ok());
                if staged_gone {
                    let _ = remove_windows_transaction(journal_path);
                }
            } else {
                discard_windows_staged(&mut staged, journal_path, journal_present);
            }
            Err(error)
        }
    }
}

#[cfg(windows)]
fn windows_capability_create_secret(
    context: WindowsReplaceContext,
    root: &std::path::Path,
    journal_path: &std::path::Path,
    target_path: &std::path::Path,
    content: &str,
    authorization: Option<(&std::path::Path, &leveler_coding_grants::ResourceIdentity)>,
) -> std::io::Result<bool> {
    let _ = authorization; // A new object has no prior identity to bind.
    windows_capability_create(
        context,
        root,
        journal_path,
        target_path,
        content,
        None,
        true,
    )
}

#[cfg(windows)]
fn windows_capability_create_plain(
    context: WindowsReplaceContext,
    root: &std::path::Path,
    journal_path: &std::path::Path,
    target_path: &std::path::Path,
    content: &str,
    permissions: Option<std::fs::Permissions>,
) -> std::io::Result<bool> {
    windows_capability_create(
        context,
        root,
        journal_path,
        target_path,
        content,
        permissions,
        false,
    )
}

/// Compare the identity of an opened object with the frozen grant.
///
/// The identity is read from the handle, not from the path, so a rename or a
/// case-only spelling change does not break a legitimate grant and a
/// delete/recreate does not inherit one.
#[cfg(windows)]
fn verify_windows_resource_identity(
    file: &cap_std::fs::File,
    authorization: Option<(&std::path::Path, &leveler_coding_grants::ResourceIdentity)>,
) -> std::io::Result<()> {
    use std::os::windows::io::AsRawHandle;

    let Some((path, frozen)) = authorization else {
        return Ok(());
    };
    let actual = leveler_execution::filesystem_resource_from_raw_handle(path, file.as_raw_handle())
        .map_err(std::io::Error::other)?;
    if &actual != frozen {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "opened object does not match frozen resource authority",
        ));
    }
    Ok(())
}

/// Build a `std::fs::Permissions` with the given readonly flag (Windows has no
/// mode bits). Uses a short-lived probe file so we never invent an invalid
/// permissions object.
#[cfg(windows)]
fn windows_std_permissions_matching(readonly: bool) -> std::io::Result<std::fs::Permissions> {
    let path = std::env::temp_dir().join(format!(
        ".leveler-perm-probe-{}.tmp",
        leveler_core::new_uuid_string()
    ));
    std::fs::write(&path, b"")?;
    let mut permissions = std::fs::metadata(&path)?.permissions();
    permissions.set_readonly(readonly);
    let _ = std::fs::remove_file(&path);
    Ok(permissions)
}

/// Commit relative to directory descriptors opened with `NOFOLLOW`. Holding
/// each parent descriptor makes later ancestor renames/symlink swaps irrelevant
/// to the final read/create/rename operations.
#[cfg(unix)]
fn validate_descriptor_resource(
    metadata: &std::fs::Metadata,
    authorization: Option<(&std::path::Path, &leveler_coding_grants::ResourceIdentity)>,
) -> std::io::Result<()> {
    if let Some((path, frozen)) = authorization {
        let actual = leveler_execution::filesystem_resource_from_metadata(path, metadata)
            .map_err(std::io::Error::other)?;
        if &actual != frozen {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "descriptor object does not match frozen resource authority",
            ));
        }
    }
    Ok(())
}

/// A filesystem object's incarnation key within one process. Used to compare
/// the object an exchange actually displaced against the object the caller
/// verified, without re-resolving the mutable directory entry.
#[cfg(unix)]
fn metadata_identity(metadata: &std::fs::Metadata) -> (u64, u64) {
    use std::os::unix::fs::MetadataExt;
    (metadata.dev(), metadata.ino())
}

// Test-only rendezvous at the exact window an external process would use to
// swap the directory entry between the identity check and the commit. Only
// the object-binding race tests arm it, and `take()` makes it single-shot.
// Test-only hooks are thread-local: the full suite runs many unrelated
// editor/write tests in parallel, and a process-wide rendezvous would let one
// test consume another test's injected fault.
#[cfg(all(test, unix))]
thread_local! {
    static COMMIT_BARRIER: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
        const { std::cell::RefCell::new(None) };
    static EXCHANGE_BARRIER: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
        const { std::cell::RefCell::new(None) };
    static ROLLBACK_BARRIER: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
        const { std::cell::RefCell::new(None) };
    static POST_VERIFY_BARRIER: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
        const { std::cell::RefCell::new(None) };
    static DECISION_BARRIER: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
        const { std::cell::RefCell::new(None) };
    static UNSUPPORTED_EXCHANGE_ONCE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static FAIL_REVERSE_EXCHANGE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static FAIL_STAGING_SYNC_ENOSPC: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static FAIL_JOURNAL_WRITE_ENOSPC: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(all(test, unix))]
macro_rules! arm_hook {
    ($slot:ident, $body:expr) => {
        $slot.with(|slot| *slot.borrow_mut() = Some(Box::new($body)));
    };
}

#[cfg(unix)]
fn run_commit_barrier() {
    #[cfg(test)]
    {
        let run = COMMIT_BARRIER.with(|slot| slot.borrow_mut().take());
        if let Some(run) = run {
            run();
        }
    }
}

#[cfg(unix)]
fn run_exchange_barrier() {
    #[cfg(test)]
    {
        let run = EXCHANGE_BARRIER.with(|slot| slot.borrow_mut().take());
        if let Some(run) = run {
            run();
        }
    }
}

#[cfg(unix)]
fn run_rollback_barrier() {
    #[cfg(test)]
    {
        let run = ROLLBACK_BARRIER.with(|slot| slot.borrow_mut().take());
        if let Some(run) = run {
            run();
        }
    }
}

#[cfg(unix)]
fn run_post_verify_barrier() {
    #[cfg(test)]
    {
        let run = POST_VERIFY_BARRIER.with(|slot| slot.borrow_mut().take());
        if let Some(run) = run {
            run();
        }
    }
}

/// Runs after the verified decision is durable and before the displaced
/// object is removed. A crash here must be recoverable without re-deriving the
/// decision from the displaced object.
#[cfg(unix)]
fn run_decision_barrier() {
    #[cfg(test)]
    {
        let run = DECISION_BARRIER.with(|slot| slot.borrow_mut().take());
        if let Some(run) = run {
            run();
        }
    }
}

#[cfg(all(test, windows))]
thread_local! {
    static WINDOWS_COMMIT_BARRIER: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
        const { std::cell::RefCell::new(None) };
}

/// Runs after the final Windows verification read and before the rename. A
/// test lands an external write here to prove the commit boundary denies it.
#[cfg(windows)]
fn run_windows_commit_barrier() {
    #[cfg(test)]
    {
        let run = WINDOWS_COMMIT_BARRIER.with(|slot| slot.borrow_mut().take());
        if let Some(run) = run {
            run();
        }
    }
}

/// Atomic directory-entry exchange. Test-only fault injection simulates a
/// filesystem that rejects `RENAME_EXCHANGE`; production always calls it.
#[cfg(unix)]
fn atomic_exchange(
    directory: &impl std::os::fd::AsFd,
    from: &str,
    to: &std::ffi::OsStr,
) -> Result<(), rustix::io::Errno> {
    #[cfg(test)]
    if UNSUPPORTED_EXCHANGE_ONCE.with(|cell| cell.replace(false)) {
        return Err(rustix::io::Errno::NOTSUP);
    }
    rustix::fs::renameat_with(
        directory,
        from,
        directory,
        to,
        rustix::fs::RenameFlags::EXCHANGE,
    )
}

/// Reverse exchange used by rollback and crash recovery. Test-only fault
/// injection records a failure once; production calls the kernel directly.
#[cfg(unix)]
fn reverse_exchange(
    directory: &impl std::os::fd::AsFd,
    from: &str,
    to: &std::ffi::OsStr,
) -> Result<(), rustix::io::Errno> {
    #[cfg(all(test, unix))]
    if FAIL_REVERSE_EXCHANGE.with(|cell| cell.replace(false)) {
        return Err(rustix::io::Errno::NOSPC);
    }
    rustix::fs::renameat_with(
        directory,
        from,
        directory,
        to,
        rustix::fs::RenameFlags::EXCHANGE,
    )
}

/// Outcome of startup recovery over pending replace transactions.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct PendingFileRecovery {
    /// Records whose outcome was established (any of committed, rolled back,
    /// or unchanged).
    pub recovered: usize,
    pub committed: usize,
    pub rolled_back: usize,
    /// Records with insufficient evidence. Their journal is deliberately kept:
    /// a user must decide what the current file content means.
    pub unresolved: usize,
    pub failures: Vec<String>,
}

/// Recover pending workspace replace transactions left by an unclean exit.
/// Each journal is processed under its target lock, so recovery is idempotent
/// and concurrent runtimes cannot both commit or roll back the same record.
#[cfg(unix)]
pub fn recover_pending_file_transactions(
    environment: &leveler_core::EnvSnapshot,
) -> PendingFileRecovery {
    let mut outcome = PendingFileRecovery::default();
    let home = leveler_core::LevelerHome::resolve(environment);
    let Ok(entries) = std::fs::read_dir(home.locks_dir()) else {
        return outcome;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|extension| extension.to_str()) != Some("txn") {
            continue;
        }
        let lock_path = path.with_extension("lock");
        let result = (|| -> std::io::Result<TransactionRecovery> {
            let _lock = TargetLock::acquire(lock_path)?;
            recover_transaction_file(&path)
        })();
        match result {
            Ok(TransactionRecovery::Committed) => {
                outcome.recovered += 1;
                outcome.committed += 1;
            }
            Ok(TransactionRecovery::RolledBack) => {
                outcome.recovered += 1;
                outcome.rolled_back += 1;
            }
            Ok(TransactionRecovery::NoChange) => outcome.recovered += 1,
            Ok(TransactionRecovery::Unresolved { reason }) => {
                outcome.unresolved += 1;
                outcome.failures.push(reason);
            }
            Err(error) => outcome
                .failures
                .push(format!("{}: {error}", path.display())),
        }
    }
    outcome
}

/// Platforms with no file-transaction journal report no pending records.
#[cfg(not(any(unix, windows)))]
pub fn recover_pending_file_transactions(
    _environment: &leveler_core::EnvSnapshot,
) -> PendingFileRecovery {
    PendingFileRecovery::default()
}

/// Filesystem metadata attached to the exact bytes of one object version.
/// Used by the in-flight commit, rollback, and the durable transaction record
/// so recovery can recognize which object is at each name after a crash.
#[cfg(unix)]
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct ObjectStamp {
    dev: u64,
    ino: u64,
    mode: u32,
    uid: u32,
    gid: u32,
    len: u64,
    sha256: String,
}

#[cfg(unix)]
impl ObjectStamp {
    fn from_bytes(metadata: &std::fs::Metadata, bytes: &[u8]) -> Self {
        use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
        Self {
            dev: metadata.dev(),
            ino: metadata.ino(),
            mode: metadata.permissions().mode(),
            uid: metadata.uid(),
            gid: metadata.gid(),
            len: bytes.len() as u64,
            sha256: content_sha256(bytes),
        }
    }
}

#[cfg(any(unix, windows))]
fn content_sha256(bytes: &[u8]) -> String {
    use sha2::Digest as _;
    use std::fmt::Write as _;
    let digest = sha2::Sha256::digest(bytes);
    let mut hex = String::with_capacity(64);
    for byte in digest {
        write!(hex, "{byte:02x}").expect("writing to String");
    }
    hex
}

/// Stamp of whatever the name currently resolves to, without following a
/// final symlink. `None` when the entry is absent, is not a regular file, or
/// cannot be read. Never used to decide that an unverified object may be
/// deleted; it only classifies what recovery is looking at.
#[cfg(unix)]
fn probe_object<P: rustix::path::Arg>(
    directory: &impl std::os::fd::AsFd,
    name: P,
) -> Option<ObjectStamp> {
    use rustix::fs::{Mode, OFlags, openat};
    let fd = openat(
        directory,
        name,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .ok()?;
    let mut file = std::fs::File::from(fd);
    let metadata = file.metadata().ok()?;
    if !metadata.is_file() {
        return None;
    }
    let mut bytes = Vec::new();
    std::io::Read::read_to_end(&mut file, &mut bytes).ok()?;
    Some(ObjectStamp::from_bytes(&metadata, &bytes))
}

/// The durable, minimal record written and fsynced before the atomic
/// exchange. It stores paths and content hashes only — never file contents —
/// so a crash after the exchange is recoverable without the caller's memory
/// and without copying credential plaintext anywhere else.
/// Identity of the exact parent directory the exchange was resolved against.
/// Startup recovery re-opens the path from the journal; without this check a
/// renamed-away and recreated parent would let recovery act in a different
/// directory that happens to have the same path.
#[cfg(unix)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct DirectoryIdentity {
    dev: u64,
    ino: u64,
}

#[cfg(unix)]
fn directory_identity(directory: &impl std::os::fd::AsFd) -> std::io::Result<DirectoryIdentity> {
    use std::os::unix::fs::MetadataExt as _;
    let metadata = std::fs::File::from(rustix::io::dup(directory)?).metadata()?;
    Ok(DirectoryIdentity {
        dev: metadata.dev(),
        ino: metadata.ino(),
    })
}

#[cfg(unix)]
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
struct ReplaceTransaction {
    version: u32,
    root: String,
    relative: String,
    temp_name: String,
    parent: DirectoryIdentity,
    approved: ObjectStamp,
    staged: ObjectStamp,
    /// Durable stage of the transaction. Version 1 records predate the field
    /// and are always `Prepared`; a verified decision is written only after the
    /// displaced object and the published object have both been checked.
    #[serde(default)]
    phase: TransactionPhase,
}

#[cfg(unix)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
enum TransactionPhase {
    /// The exchange may or may not have happened; recovery must establish the
    /// result from the objects that still exist.
    #[default]
    Prepared,
    /// The exchange was verified in the live path and the decision was made
    /// durable. Cleanup may be completed without re-deriving the decision.
    Verified,
}

/// How one pending replace record was resolved.
#[cfg(unix)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum TransactionRecovery {
    /// The staged replacement is published and its commit was verified.
    Committed,
    /// The exchange was undone; the displaced object is back at the target.
    RolledBack,
    /// The exchange never happened; the target was unchanged.
    NoChange,
    /// The evidence is insufficient to decide. The record is kept.
    Unresolved { reason: String },
}

#[cfg(unix)]
fn transaction_object_path(transaction: &ReplaceTransaction) -> std::path::PathBuf {
    let relative = std::path::Path::new(&transaction.relative);
    let parent = relative
        .parent()
        .unwrap_or_else(|| std::path::Path::new(""));
    std::path::Path::new(&transaction.root)
        .join(parent)
        .join(&transaction.temp_name)
}

#[cfg(unix)]
fn write_transaction(
    journal_path: &std::path::Path,
    transaction: &ReplaceTransaction,
) -> std::io::Result<()> {
    use std::io::Write as _;
    #[cfg(all(test, unix))]
    if FAIL_JOURNAL_WRITE_ENOSPC.with(|cell| cell.replace(false)) {
        return Err(std::io::Error::from(rustix::io::Errno::NOSPC));
    }
    if let Some(parent) = journal_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let file_name = journal_path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("transaction");
    let temporary = journal_path.with_file_name(format!(
        ".{file_name}.{}.tmp",
        leveler_core::new_uuid_string()
    ));
    let body = serde_json::to_vec(transaction)
        .map_err(|error| std::io::Error::other(format!("encode replace transaction: {error}")))?;
    let write = (|| -> std::io::Result<()> {
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            options.mode(0o600);
        }
        let mut file = options.open(&temporary)?;
        file.write_all(&body)?;
        file.sync_all()?;
        std::fs::rename(&temporary, journal_path)?;
        Ok(())
    })();
    if write.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    write
}

#[cfg(unix)]
fn remove_transaction(journal_path: &std::path::Path) -> std::io::Result<()> {
    match std::fs::remove_file(journal_path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

/// A conflict that preserved every object is still a failed operation for the
/// caller: nothing was confirmed, and the user must know where the preserved
/// version lives before re-reading and retrying.
#[cfg(unix)]
fn conflict_error(transaction: &ReplaceTransaction, message: &str) -> std::io::Error {
    std::io::Error::other(format!(
        "{message}; the displaced object is preserved at {}; re-read {}/{} and retry",
        transaction_object_path(transaction).display(),
        transaction.root.trim_end_matches('/'),
        transaction.relative
    ))
}

/// Restore the object the exchange displaced, without ever deleting content
/// we did not stage and verify. A writer that touched the published name after
/// the exchange keeps that content in place; the displaced object stays at the
/// staging name as conflict evidence.
#[cfg(unix)]
fn rollback_displaced(
    directory: &impl std::os::fd::AsFd,
    file_name: &std::ffi::OsStr,
    transaction: &ReplaceTransaction,
    journal_path: &std::path::Path,
) -> std::io::Result<()> {
    use rustix::fs::{AtFlags, unlinkat};
    run_rollback_barrier();
    let temp_name = transaction.temp_name.as_str();
    if probe_object(directory, file_name).as_ref() != Some(&transaction.staged) {
        remove_transaction(journal_path)?;
        return Err(conflict_error(
            transaction,
            "another writer changed the target after the atomic exchange; \
             the rollback did not overwrite it",
        ));
    }
    if let Err(error) = reverse_exchange(directory, temp_name, file_name) {
        return Err(std::io::Error::other(format!(
            "commit race detected but the displaced object could not be restored: {error}; \
             the target still holds the unconfirmed replacement and the displaced object \
             remains at {}; the pending replace record is kept at {} so a retry can \
             complete the rollback",
            transaction_object_path(transaction).display(),
            journal_path.display()
        )));
    }
    let after = probe_object(directory, temp_name);
    if after.as_ref() == Some(&transaction.staged) {
        unlinkat(directory, temp_name, AtFlags::empty())?;
        remove_transaction(journal_path)?;
        Ok(())
    } else {
        remove_transaction(journal_path)?;
        Err(conflict_error(
            transaction,
            "the target was rewritten again during rollback; \n\
             the rollback restored the displaced object and preserved the later writer's content",
        ))
    }
}

#[cfg(unix)]
fn descriptor_relative_replace(
    root: &impl std::os::fd::AsFd,
    root_path: &std::path::Path,
    relative: &std::path::Path,
    temp_name: &str,
    expected: &str,
    replacement: &str,
    authorization: Option<(&std::path::Path, &leveler_coding_grants::ResourceIdentity)>,
    private: bool,
    journal_path: &std::path::Path,
) -> std::io::Result<Option<(std::fs::Permissions, std::fs::Metadata)>> {
    use rustix::fs::{AtFlags, Mode, OFlags, openat, unlinkat};
    use std::io::{Read, Write};

    let (directory, file_name) = open_relative_parent(root, relative, false)?;
    // A previous process may have died between exchange and cleanup. Recover
    // that exact path before touching it; a surviving conflict aborts this
    // operation instead of overwriting evidence.
    if journal_path.exists() {
        match recover_transaction_with_parent(&directory, &file_name, journal_path)? {
            TransactionRecovery::Unresolved { reason } => {
                return Err(std::io::Error::other(reason));
            }
            TransactionRecovery::Committed
            | TransactionRecovery::RolledBack
            | TransactionRecovery::NoChange => {}
        }
    }
    let target_fd = openat(
        &directory,
        &file_name,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )?;
    let mut target = std::fs::File::from(target_fd);
    let target_metadata = target.metadata()?;
    validate_descriptor_resource(&target_metadata, authorization)?;
    let target_permissions = target_metadata.permissions();
    let approved_owner = {
        use std::os::unix::fs::MetadataExt as _;
        (target_metadata.uid(), target_metadata.gid())
    };
    let mut current = String::new();
    target.read_to_string(&mut current)?;
    if current != expected {
        return Ok(None);
    }
    let approved_identity = metadata_identity(&target_metadata);

    let temp_fd = openat(
        &directory,
        temp_name,
        OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::RUSR | Mode::WUSR,
    )?;
    let mut temp = std::fs::File::from(temp_fd);
    // A credential replacement must not copy the destination's old mode: the
    // staged file is created 0600 and must stay 0600 until the rename. Copying
    // a broad mode here would expose the new plaintext before the post-commit
    // tightening, exactly the window the Windows path avoids.
    if !private {
        temp.set_permissions(target_permissions.clone())?;
    }
    #[cfg(all(test, unix))]
    let injected_staging_error = FAIL_STAGING_SYNC_ENOSPC.with(|cell| cell.replace(false));
    #[cfg(not(all(test, unix)))]
    let injected_staging_error = false;
    if let Err(error) = temp.write_all(replacement.as_bytes()).and_then(|_| {
        if injected_staging_error {
            Err(std::io::Error::from(rustix::io::Errno::NOSPC))
        } else {
            temp.sync_all()
        }
    }) {
        let _ = unlinkat(&directory, temp_name, AtFlags::empty());
        return Err(error);
    }
    let receipt_metadata = temp.metadata()?;
    let transaction = ReplaceTransaction {
        version: 2,
        root: root_path.to_string_lossy().into_owned(),
        relative: relative.to_string_lossy().into_owned(),
        temp_name: temp_name.to_string(),
        parent: directory_identity(&directory)?,
        approved: ObjectStamp::from_bytes(&target_metadata, expected.as_bytes()),
        staged: ObjectStamp::from_bytes(&receipt_metadata, replacement.as_bytes()),
        phase: TransactionPhase::Prepared,
    };
    // The record must be durable before the entry is swapped: after a SIGKILL
    // between exchange and verification, this is the only authority that can
    // tell a verified commit from an unverified stale write.
    if let Err(error) = write_transaction(journal_path, &transaction) {
        let _ = unlinkat(&directory, temp_name, AtFlags::empty());
        return Err(error);
    }

    // ONE atomic exchange both publishes the staged content and detaches the
    // entry the name held at that instant; the decision is then made from the
    // object that was actually displaced. No name is re-resolved between
    // proving identity and causing the effect, so a same-inode content or mode
    // change that landed after the read is detected and rolled back instead of
    // being silently overwritten.
    //
    // This is an atomic directory-entry exchange plus post-hoc verification,
    // not a filesystem compare-and-swap. The remaining boundary is documented
    // in `EXCHANGE-ROLLBACK-RECOVERY.md`.
    run_commit_barrier();
    if let Err(error) = atomic_exchange(&directory, temp_name, &file_name) {
        let _ = unlinkat(&directory, temp_name, AtFlags::empty());
        remove_transaction(journal_path)?;
        if exchange_unsupported(error) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::Unsupported,
                format!(
                    "{} does not support the atomic rename exchange (RENAME_EXCHANGE) required \
                     for a safe replace; refusing the write instead of falling back to a \
                     recheck-then-rename that can overwrite a concurrent change. Move the \
                     workspace to a filesystem that supports atomic exchange, or write a new \
                     file and move it into place yourself",
                    relative.display()
                ),
            ));
        }
        return Err(error.into());
    }
    run_exchange_barrier();

    let displaced = verify_displaced_object(
        &directory,
        temp_name,
        approved_identity,
        approved_owner,
        &target_permissions,
        expected,
    );
    match displaced {
        Ok(DisplacedObject::Approved) => {
            // The displaced object is the version we read. Before claiming the
            // replacement took effect, make sure the object now at the target
            // is still exactly what we staged: an external write may have
            // landed after the exchange.
            if probe_object(&directory, &file_name).as_ref() != Some(&transaction.staged) {
                remove_transaction(journal_path)?;
                return Err(conflict_error(
                    &transaction,
                    "the target was modified by another writer after the atomic exchange; \
                     the requested replacement was not confirmed and was left unclaimed",
                ));
            }
            run_post_verify_barrier();
            // Persist the verified decision before cleanup. If the process
            // dies after this point, recovery does not need to re-derive the
            // decision from a displaced object that may already be gone.
            let mut verified = transaction.clone();
            verified.version = 2;
            verified.phase = TransactionPhase::Verified;
            if let Err(error) = write_transaction(journal_path, &verified) {
                return Err(std::io::Error::other(format!(
                    "the replacement was published and verified but its commit decision could \
                     not be persisted: {error}; the pending record is kept at {} so recovery can \
                     re-verify it from the displaced object",
                    journal_path.display()
                )));
            }
            run_decision_barrier();
            unlinkat(&directory, temp_name, AtFlags::empty())?;
            remove_transaction(journal_path)?;
            Ok(Some((target_permissions, receipt_metadata)))
        }
        Ok(displaced) => {
            // The entry no longer names the approved bytes. Restore it and
            // remove only our own staged content; an object we did not stage
            // and verify is never unlinked.
            rollback_displaced(
                &directory,
                file_name.as_os_str(),
                &transaction,
                journal_path,
            )?;
            match displaced {
                DisplacedObject::Substituted => Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "directory entry changed during commit; resource binding refused",
                )),
                _ => Ok(None),
            }
        }
        Err(error) => {
            rollback_displaced(
                &directory,
                file_name.as_os_str(),
                &transaction,
                journal_path,
            )?;
            Err(error)
        }
    }
}

#[cfg(unix)]
fn recover_transaction_with_parent(
    directory: &impl std::os::fd::AsFd,
    file_name: &std::ffi::OsStr,
    journal_path: &std::path::Path,
) -> std::io::Result<TransactionRecovery> {
    use rustix::fs::{AtFlags, unlinkat};
    let body = std::fs::read(journal_path)?;
    let transaction: ReplaceTransaction = serde_json::from_slice(&body).map_err(|error| {
        std::io::Error::other(format!(
            "corrupt replace transaction {}: {error}",
            journal_path.display()
        ))
    })?;
    if transaction.version != 1 && transaction.version != 2 {
        return Err(std::io::Error::other(format!(
            "unsupported replace transaction version {} at {}",
            transaction.version,
            journal_path.display()
        )));
    }
    if transaction.relative.is_empty()
        || std::path::Path::new(&transaction.relative)
            .components()
            .any(|component| !matches!(component, std::path::Component::Normal(_)))
    {
        return Err(std::io::Error::other(format!(
            "replace transaction {} names a non-relative path",
            journal_path.display()
        )));
    }
    let expected_name = std::path::Path::new(&transaction.relative)
        .file_name()
        .map(std::ffi::OsStr::to_owned)
        .ok_or_else(|| std::io::Error::other("replace transaction has no file name"))?;
    if expected_name != file_name {
        return Err(std::io::Error::other(format!(
            "replace transaction {} does not belong to this target",
            journal_path.display()
        )));
    }
    if directory_identity(directory)? != transaction.parent {
        return Err(std::io::Error::other(format!(
            "replace transaction {} was recorded for a different parent directory \
             (the workspace parent was renamed or replaced); the record is kept at {} \
             and neither directory was modified",
            journal_path.display(),
            journal_path.display()
        )));
    }
    let target = probe_object(directory, file_name);
    let temp = probe_object(directory, transaction.temp_name.as_str());
    let target_is = |stamp: &ObjectStamp| target.as_ref() == Some(stamp);
    let temp_is = |stamp: &ObjectStamp| temp.as_ref() == Some(stamp);

    if target_is(&transaction.staged) {
        if temp_is(&transaction.approved) {
            // The exchange displaced the approved object and the published
            // object is still exactly what this transaction staged. That is
            // the same verification the live path performs, re-established
            // from the durable objects.
            unlinkat(directory, transaction.temp_name.as_str(), AtFlags::empty())?;
            remove_transaction(journal_path)?;
            return Ok(TransactionRecovery::Committed);
        }
        if temp.is_none() {
            if transaction.phase == TransactionPhase::Verified {
                // The decision was durable before the crash. Losing the
                // displaced object is cleanup evidence loss, not a reason to
                // turn a verified commit back into an unknown result.
                remove_transaction(journal_path)?;
                return Ok(TransactionRecovery::Committed);
            }
            // R-06: the target matching the staged bytes does not prove the
            // exchange displaced the object this transaction read. Without
            // that object the commit decision cannot be re-established, so
            // keep the record and state the uncertainty. The target is not
            // touched: it may already be the intended replacement.
            return Ok(TransactionRecovery::Unresolved {
                reason: format!(
                    "replace transaction {} has an unknown result: {} equals the staged \
                     replacement, but the object displaced by the atomic exchange is missing, \
                     so the previous content cannot be verified. No commit is claimed and the \
                     record is kept. Inspect {}; if the current content is what you want, \
                     remove {} to accept it and unblock the file; otherwise restore your own \
                     copy first",
                    journal_path.display(),
                    file_name.to_string_lossy(),
                    file_name.to_string_lossy(),
                    journal_path.display()
                ),
            });
        }
        if transaction.phase == TransactionPhase::Verified {
            // The verified decision is durable. A third party now owns the
            // staging name; preserve it and settle the transaction.
            remove_transaction(journal_path)?;
            return Ok(TransactionRecovery::Committed);
        }
        // Exchange happened but the displaced object is not the approved
        // version: the commit was going to be refused. Roll it back exactly
        // as the live path would.
        if let Err(error) = reverse_exchange(directory, transaction.temp_name.as_str(), file_name) {
            return Err(std::io::Error::other(format!(
                "pending replace at {} could not be rolled back: {error}; the transaction \
                 record is kept for the next attempt",
                journal_path.display()
            )));
        }
        let restored = probe_object(directory, transaction.temp_name.as_str());
        if restored.as_ref() == Some(&transaction.staged) {
            unlinkat(directory, transaction.temp_name.as_str(), AtFlags::empty())?;
            remove_transaction(journal_path)?;
            return Ok(TransactionRecovery::RolledBack);
        }
        remove_transaction(journal_path)?;
        return Err(conflict_error(
            &transaction,
            "crash recovery detected a writer that changed the target during rollback; \
             the later content was preserved",
        ));
    }

    if target_is(&transaction.approved) {
        if temp_is(&transaction.staged) {
            // Crash before the exchange: the staged file is ours and the
            // target never changed.
            unlinkat(directory, transaction.temp_name.as_str(), AtFlags::empty())?;
            remove_transaction(journal_path)?;
            return Ok(TransactionRecovery::NoChange);
        }
        remove_transaction(journal_path)?;
        if temp.is_none() {
            // The staged file is gone and the target is unchanged.
            return Ok(TransactionRecovery::NoChange);
        }
        return Err(conflict_error(
            &transaction,
            "crash recovery found the staged file modified before the exchange; \
             the target was left unchanged",
        ));
    }

    if target.is_none() && temp_is(&transaction.staged) {
        // Crash before the exchange and the target was removed externally;
        // our staged object was never published.
        unlinkat(directory, transaction.temp_name.as_str(), AtFlags::empty())?;
        remove_transaction(journal_path)?;
        return Ok(TransactionRecovery::NoChange);
    }

    if temp_is(&transaction.staged) {
        // A rollback already performed its reverse exchange before the crash:
        // our staged object is back at the staging name and the displaced
        // object (if any) owns the target. Removing our own object loses
        // nothing and the target is preserved untouched.
        unlinkat(directory, transaction.temp_name.as_str(), AtFlags::empty())?;
        remove_transaction(journal_path)?;
        return Ok(TransactionRecovery::RolledBack);
    }

    // Any other combination means a later writer owns the target, or the
    // staged object was modified after the crash. Never touch either name;
    // preserve the evidence, drop the record, and report the conflict.
    remove_transaction(journal_path)?;
    Err(conflict_error(
        &transaction,
        "crash recovery found that the target changed after the interrupted replace; \
         nothing was overwritten or deleted",
    ))
}

#[cfg(unix)]
pub(crate) fn recover_transaction_file(
    journal_path: &std::path::Path,
) -> std::io::Result<TransactionRecovery> {
    if !journal_path.exists() {
        return Ok(TransactionRecovery::NoChange);
    }
    let body = std::fs::read(journal_path)?;
    let transaction: ReplaceTransaction = serde_json::from_slice(&body).map_err(|error| {
        std::io::Error::other(format!(
            "corrupt replace transaction {}: {error}",
            journal_path.display()
        ))
    })?;
    if transaction.version != 1 && transaction.version != 2 {
        return Err(std::io::Error::other(format!(
            "unsupported replace transaction version {} at {}",
            transaction.version,
            journal_path.display()
        )));
    }
    let relative = std::path::Path::new(&transaction.relative);
    if relative.is_absolute()
        || relative
            .components()
            .any(|component| !matches!(component, std::path::Component::Normal(_)))
    {
        return Err(std::io::Error::other(format!(
            "replace transaction {} names a non-relative path",
            journal_path.display()
        )));
    }
    let root_fd = rustix::fs::open(
        std::path::Path::new(&transaction.root),
        rustix::fs::OFlags::RDONLY | rustix::fs::OFlags::DIRECTORY | rustix::fs::OFlags::CLOEXEC,
        rustix::fs::Mode::empty(),
    )?;
    let (directory, file_name) = open_relative_parent(&root_fd, relative, false)?;
    recover_transaction_with_parent(&directory, &file_name, journal_path)
}

/// What the atomic exchange actually displaced.
#[cfg(unix)]
enum DisplacedObject {
    /// The object this commit read: same identity, bytes and access mode.
    Approved,
    /// The approved object was modified after the commit read it.
    Changed,
    /// The name no longer resolved to the approved object.
    Substituted,
}

/// Verify the displaced object after the atomic exchange.
///
/// This is the commit decision: it runs on the object that left the name, so a
/// same-inode write or chmod between the pre-read and the exchange cannot be
/// mistaken for the approved version.
#[cfg(unix)]
fn verify_displaced_object(
    directory: &impl std::os::fd::AsFd,
    name: &str,
    approved_identity: (u64, u64),
    approved_owner: (u32, u32),
    approved_permissions: &std::fs::Permissions,
    expected: &str,
) -> std::io::Result<DisplacedObject> {
    use std::io::Read;
    use std::os::unix::fs::{MetadataExt as _, PermissionsExt};
    let Ok(fd) = rustix::fs::openat(
        directory,
        name,
        rustix::fs::OFlags::RDONLY
            | rustix::fs::OFlags::NOFOLLOW
            | rustix::fs::OFlags::NONBLOCK
            | rustix::fs::OFlags::CLOEXEC,
        rustix::fs::Mode::empty(),
    ) else {
        return Ok(DisplacedObject::Substituted);
    };
    let mut file = std::fs::File::from(fd);
    let metadata = file.metadata()?;
    if metadata_identity(&metadata) != approved_identity {
        return Ok(DisplacedObject::Substituted);
    }
    if (metadata.uid(), metadata.gid()) != approved_owner
        || metadata.permissions().mode() != approved_permissions.mode()
    {
        return Ok(DisplacedObject::Changed);
    }
    let mut current = String::new();
    match file.read_to_string(&mut current) {
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::InvalidData => {
            return Ok(DisplacedObject::Changed);
        }
        Err(error) => return Err(error),
    }
    Ok(if current == expected {
        DisplacedObject::Approved
    } else {
        DisplacedObject::Changed
    })
}

/// Whether the filesystem rejected the atomic exchange itself, rather than the
/// requested effect. Only then may recovery fall back to a recheck+rename.
#[cfg(unix)]
fn exchange_unsupported(error: rustix::io::Errno) -> bool {
    matches!(
        error,
        rustix::io::Errno::NOSYS | rustix::io::Errno::INVAL | rustix::io::Errno::NOTSUP
    )
}

#[cfg(unix)]
fn descriptor_relative_create(
    root: &impl std::os::fd::AsFd,
    relative: &std::path::Path,
    temp_name: &str,
    content: &str,
    permissions: Option<std::fs::Permissions>,
    authorization: Option<(&std::path::Path, &leveler_coding_grants::ResourceIdentity)>,
) -> std::io::Result<Option<std::fs::Metadata>> {
    use rustix::fs::{AtFlags, Mode, OFlags, linkat, openat, unlinkat};
    use std::io::Write;

    // Resource grants cannot invent authority for new parent directories.
    let (directory, file_name) = open_relative_parent(root, relative, authorization.is_none())?;
    let parent_metadata = std::fs::File::from(rustix::io::dup(&directory)?).metadata()?;
    validate_descriptor_resource(&parent_metadata, authorization)?;
    let temp_fd = openat(
        &directory,
        temp_name,
        OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::RUSR | Mode::WUSR,
    )?;
    let mut temp = std::fs::File::from(temp_fd);
    if let Some(permissions) = permissions {
        temp.set_permissions(permissions)?;
    }
    if let Err(error) = temp
        .write_all(content.as_bytes())
        .and_then(|_| temp.sync_all())
    {
        let _ = unlinkat(&directory, temp_name, AtFlags::empty());
        return Err(error);
    }
    let receipt_metadata = temp.metadata()?;
    let linked = match linkat(
        &directory,
        temp_name,
        &directory,
        &file_name,
        AtFlags::empty(),
    ) {
        Ok(()) => true,
        Err(error) if error == rustix::io::Errno::EXIST => false,
        Err(error) => {
            let _ = unlinkat(&directory, temp_name, AtFlags::empty());
            return Err(error.into());
        }
    };
    let _ = unlinkat(&directory, temp_name, AtFlags::empty());
    Ok(linked.then_some(receipt_metadata))
}

#[cfg(unix)]
fn open_relative_parent(
    root: &impl std::os::fd::AsFd,
    relative: &std::path::Path,
    create_missing: bool,
) -> std::io::Result<(std::os::fd::OwnedFd, std::ffi::OsString)> {
    use rustix::fs::{Mode, OFlags, mkdirat, openat};

    let mut directory = rustix::io::dup(root)?;
    let mut components = relative.components().peekable();
    let mut file_name = None;
    while let Some(component) = components.next() {
        let std::path::Component::Normal(name) = component else {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "non-normal workspace path",
            ));
        };
        if components.peek().is_none() {
            file_name = Some(name.to_os_string());
            break;
        }
        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        directory = match openat(&directory, name, flags, Mode::empty()) {
            Ok(next) => next,
            Err(error) if create_missing && error == rustix::io::Errno::NOENT => {
                match mkdirat(
                    &directory,
                    name,
                    Mode::RUSR
                        | Mode::WUSR
                        | Mode::XUSR
                        | Mode::RGRP
                        | Mode::XGRP
                        | Mode::ROTH
                        | Mode::XOTH,
                ) {
                    Ok(()) => {}
                    Err(error) if error == rustix::io::Errno::EXIST => {}
                    Err(error) => return Err(error.into()),
                }
                openat(&directory, name, flags, Mode::empty())?
            }
            Err(error) => return Err(error.into()),
        };
    }
    let file_name = file_name.ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::InvalidInput, "missing file name")
    })?;
    Ok((directory, file_name))
}

/// Advisory cross-process write lock for one target file, held across the
/// compare + rename commit. The lock file lives under `<leveler home>/locks/`
/// (see [`leveler_project::layout::target_lock_path`]), never in the
/// workspace.
///
/// On unix, release unlinks the path while the flock is still held, and
/// acquisition re-checks that the path still names the locked inode — a
/// waiter that locked a just-unlinked file detects the corpse and retries.
/// On other platforms the file persists (unlink-while-locked is not safe
/// there); it is a few bytes in a leveler-private directory.
struct TargetLock {
    path: std::path::PathBuf,
    _file: std::fs::File,
}

impl TargetLock {
    fn acquire(path: std::path::PathBuf) -> std::io::Result<Self> {
        use fs2::FileExt;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        #[allow(clippy::never_loop)]
        loop {
            let file = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .open(&path)?;
            file.lock_exclusive()?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                let held = file.metadata()?;
                match std::fs::metadata(&path) {
                    Ok(live) if live.ino() == held.ino() && live.dev() == held.dev() => {}
                    // The holder unlinked (and possibly a new waiter re-created)
                    // the path while we blocked: we locked a dead inode.
                    Ok(_) => continue,
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                    Err(e) => return Err(e),
                }
            }
            return Ok(Self { path, _file: file });
        }
    }
}

impl Drop for TargetLock {
    fn drop(&mut self) {
        // Unlink before `_file` drops (which releases the flock): waiters
        // verify inode identity after locking, so removing the path first is
        // race-free.
        #[cfg(unix)]
        let _ = std::fs::remove_file(&self.path);
        #[cfg(not(unix))]
        let _ = &self.path;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Windows directory capabilities are opened without FILE_SHARE_DELETE.
    /// A hostile process therefore cannot rename the parent away and install
    /// a junction between our CAS read and final rename.
    #[cfg(windows)]
    #[test]
    fn windows_parent_capability_blocks_directory_swap_through_commit() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("src")).unwrap();
        std::fs::write(root.path().join("src/lib.rs"), "old\n").unwrap();
        let workspace = leveler_execution::Workspace::new(root.path()).unwrap();
        let root_dir = workspace.root_dir();
        let context =
            open_windows_replace_context(&root_dir, std::path::Path::new("src/lib.rs")).unwrap();
        let journal = root.path().join("test.txn");
        let target = root.path().join("src/lib.rs");

        assert!(
            std::fs::rename(root.path().join("src"), root.path().join("src-old")).is_err(),
            "an open parent capability must deny the rename needed for a junction swap"
        );
        assert!(
            windows_capability_replace(
                context,
                workspace.root(),
                &journal,
                &target,
                "old\n",
                "new\n",
                None,
            )
            .unwrap()
            .is_some(),
            "CAS replace should commit when expected content matches"
        );
        assert_eq!(
            std::fs::read_to_string(root.path().join("src/lib.rs")).unwrap(),
            "new\n"
        );
    }

    /// A writer that already holds the target must make the replace stale, not
    /// let it overwrite the writer's object. The holder shares delete so the
    /// only thing that can refuse the commit is the write-share check.
    #[cfg(windows)]
    #[test]
    fn windows_replace_refuses_a_writer_holding_the_target() {
        use std::os::windows::fs::OpenOptionsExt as _;
        const FILE_SHARE_READ: u32 = 0x1;
        const FILE_SHARE_WRITE: u32 = 0x2;
        const FILE_SHARE_DELETE: u32 = 0x4;
        let root = tempfile::tempdir().unwrap();
        let target = root.path().join("file.txt");
        std::fs::write(&target, "approved\n").unwrap();
        let workspace = leveler_execution::Workspace::new(root.path()).unwrap();
        let context =
            open_windows_replace_context(&workspace.root_dir(), std::path::Path::new("file.txt"))
                .unwrap();
        let mut holder = std::fs::OpenOptions::new()
            .write(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
            .open(&target)
            .unwrap();
        let journal = root.path().join("test.txn");
        let result = windows_capability_replace(
            context,
            workspace.root(),
            &journal,
            &target,
            "approved\n",
            "replacement\n",
            None,
        );
        assert!(
            matches!(result, Ok(None)),
            "a live writer must make the replace stale: {result:?}"
        );
        use std::io::Write as _;
        holder.write_all(b"external\n").unwrap();
        drop(holder);
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "external\n");
    }

    /// A write that lands after the final verification read and before the
    /// rename must not be overwritten. The rendezvous runs at the real commit
    /// boundary; the expected outcome is that the OS denies the external write
    /// while the verified handle is held.
    #[cfg(windows)]
    #[test]
    fn windows_replace_blocks_a_write_at_the_commit_boundary() {
        let root = tempfile::tempdir().unwrap();
        let target = root.path().join("file.txt");
        std::fs::write(&target, "approved\n").unwrap();
        let workspace = leveler_execution::Workspace::new(root.path()).unwrap();
        let context =
            open_windows_replace_context(&workspace.root_dir(), std::path::Path::new("file.txt"))
                .unwrap();
        let raced = target.clone();
        let denied = std::sync::Arc::new(std::sync::Mutex::new(None));
        let flag = denied.clone();
        WINDOWS_COMMIT_BARRIER.with(|slot| {
            *slot.borrow_mut() = Some(Box::new(move || {
                let result = std::fs::write(&raced, "external\n");
                *flag.lock().unwrap() = Some(result.is_err());
            }));
        });
        let journal = root.path().join("test.txn");
        let result = windows_capability_replace(
            context,
            workspace.root(),
            &journal,
            &target,
            "approved\n",
            "replacement\n",
            None,
        );
        assert!(
            matches!(result, Ok(Some(_))),
            "the uncontended replace must commit: {result:?}"
        );
        assert_eq!(
            *denied.lock().unwrap(),
            Some(true),
            "a write at the commit boundary must be denied"
        );
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "replacement\n");
    }

    /// Junctions do not require symlink developer mode and are the common
    /// Windows escape primitive. Capability traversal must refuse one whose
    /// destination is outside the workspace before opening the lock/target.
    #[cfg(windows)]
    #[test]
    fn windows_preexisting_junction_cannot_escape_workspace() {
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("victim.txt"), "outside\n").unwrap();
        let junction = root.path().join("escape");
        // The direct `cmd /c mklink /J <link> <target>` argv form is rejected
        // on this host with "Access is denied"; the same line in a batch file
        // used to succeed. The host now also refuses reparse-point creation
        // from unsigned test processes, so skip the in-process setup and rely
        // on the signed acceptance script, which creates the junction and runs
        // `secret_windows_acceptance` against it.
        let script = outside.path().join("mklink-escape.cmd");
        std::fs::write(&script, "@echo off\r\nmklink /J \"%~1\" \"%~2\"\r\n").unwrap();
        let status = std::process::Command::new("cmd.exe")
            .arg("/D")
            .arg("/C")
            .arg(&script)
            .arg(&junction)
            .arg(outside.path())
            .status()
            .expect("launch mklink junction canary");
        let _ = std::fs::remove_file(&script);
        if !status.success() {
            eprintln!(
                "skip: this host refused reparse-point creation from the unsigned test \
                 process ({status}); scripts/secret_broker_windows_acceptance.ps1 covers \
                 the same refusal with a script-host-created junction"
            );
            return;
        }

        let workspace = leveler_execution::Workspace::new(root.path()).unwrap();
        let result = open_windows_replace_context(
            &workspace.root_dir(),
            std::path::Path::new("escape/victim.txt"),
        );
        assert!(
            result.is_err(),
            "outside junction traversal must fail closed"
        );
        assert_eq!(
            std::fs::read_to_string(outside.path().join("victim.txt")).unwrap(),
            "outside\n"
        );

        // Remove the junction itself, never recurse through it.
        std::fs::remove_dir(&junction).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn descriptor_resource_check_rejects_swap_after_path_revalidation() {
        let dir = tempfile::tempdir().unwrap();
        let parent = dir.path().canonicalize().unwrap();
        let target = parent.join("victim");
        std::fs::write(&target, "same-content").unwrap();
        let frozen = leveler_execution::resolve_filesystem_resource(&target).unwrap();
        let workspace = leveler_execution::Workspace::new(&parent).unwrap();
        // Deterministically model the gap before spawn_blocking opens the target.
        let granted =
            workspace
                .clone()
                .with_resource_bindings(vec![leveler_coding_grants::GrantBinding {
                    capability: leveler_coding_grants::Capability::FilesystemWrite,
                    resource: frozen.clone(),
                }]);
        granted
            .revalidate_write_path(&target, &leveler_execution::WriteScope::None)
            .unwrap();
        std::fs::rename(&target, parent.join("old-object")).unwrap();
        std::fs::write(&target, "same-content").unwrap();
        let replaced = descriptor_relative_replace(
            &workspace.root_fd(),
            &parent,
            std::path::Path::new("victim"),
            ".temp-replace",
            "same-content",
            "bad",
            Some((&target, &frozen)),
            false,
            &parent.join(".victim.txn"),
        );
        assert!(replaced.is_err());
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "same-content");
        let missing = parent.join("child/new");
        std::fs::create_dir(parent.join("child")).unwrap();
        let frozen_missing = leveler_execution::resolve_filesystem_resource(&missing).unwrap();
        std::fs::rename(parent.join("child"), parent.join("old-parent")).unwrap();
        std::fs::create_dir(parent.join("child")).unwrap();
        let created = descriptor_relative_create(
            &workspace.root_fd(),
            std::path::Path::new("child/new"),
            ".temp-create",
            "bad",
            None,
            Some((&missing, &frozen_missing)),
        );
        assert!(created.is_err());
        assert!(!missing.exists());
    }

    /// Phase 3B Case A: a substitute swapped into the entry *after* the
    /// identity check must not be modified, and the commit must fail closed.
    /// The rendezvous runs at the real window a hostile process would use.
    #[cfg(unix)]
    #[test]
    fn granted_replace_refuses_a_substitute_swapped_after_verification() {
        let _serial = OBJECT_BINDING_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let dir = tempfile::tempdir().unwrap();
        let parent = dir.path().canonicalize().unwrap();
        let target = parent.join("config.json");
        std::fs::write(&target, "approved\n").unwrap();
        let frozen = leveler_execution::resolve_filesystem_resource(&target).unwrap();
        let workspace = leveler_execution::Workspace::new(&parent).unwrap();
        let substitute = parent.join("substitute");
        std::fs::write(&substitute, "substitute\n").unwrap();
        let ran = arm_swap_substitute(substitute, target.clone());

        let result = descriptor_relative_replace(
            &workspace.root_fd(),
            &parent,
            std::path::Path::new("config.json"),
            ".config.json.tmp",
            "approved\n",
            "replacement\n",
            Some((&target, &frozen)),
            false,
            &parent.join(".config.json.txn"),
        );
        assert!(
            ran.load(std::sync::atomic::Ordering::SeqCst),
            "race window not exercised"
        );
        assert!(result.is_err(), "a substituted entry must be refused");
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "substitute\n");
        assert!(
            !parent.join(".config.json.tmp").exists(),
            "staged content must be cleaned up"
        );
    }

    /// An ordinary (ungranted) write must not overwrite content that landed
    /// after the last read. The commit decides from the object the atomic
    /// exchange actually displaced, not from a pre-rename recheck.
    #[cfg(unix)]
    #[test]
    fn ordinary_replace_refuses_content_written_at_the_commit_boundary() {
        let _serial = OBJECT_BINDING_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let dir = tempfile::tempdir().unwrap();
        let parent = dir.path().canonicalize().unwrap();
        let target = parent.join("file.txt");
        std::fs::write(&target, "approved\n").unwrap();
        let workspace = leveler_execution::Workspace::new(&parent).unwrap();
        let raced = target.clone();
        let ran = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = ran.clone();
        arm_hook!(COMMIT_BARRIER, move || {
            std::fs::write(&raced, "external\n").unwrap();
            flag.store(true, std::sync::atomic::Ordering::SeqCst);
        });

        let result = descriptor_relative_replace(
            &workspace.root_fd(),
            &parent,
            std::path::Path::new("file.txt"),
            ".file.txt.tmp",
            "approved\n",
            "replacement\n",
            None,
            false,
            &parent.join(".file.txt.txn"),
        );
        assert!(
            ran.load(std::sync::atomic::Ordering::SeqCst),
            "race window not exercised"
        );
        assert!(
            matches!(result, Ok(None)),
            "the write must report staleness instead of committing: {result:?}"
        );
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "external\n");
        assert!(!parent.join(".file.txt.tmp").exists());
    }

    /// A granted write must detect a same-inode content change, not only a
    /// substituted inode. The displaced object is the authority.
    #[cfg(unix)]
    #[test]
    fn granted_replace_refuses_content_changed_on_the_same_object() {
        let _serial = OBJECT_BINDING_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let dir = tempfile::tempdir().unwrap();
        let parent = dir.path().canonicalize().unwrap();
        let target = parent.join("config.json");
        std::fs::write(&target, "approved\n").unwrap();
        let frozen = leveler_execution::resolve_filesystem_resource(&target).unwrap();
        let workspace = leveler_execution::Workspace::new(&parent).unwrap();
        let raced = target.clone();
        let ran = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = ran.clone();
        arm_hook!(COMMIT_BARRIER, move || {
            std::fs::write(&raced, "external\n").unwrap();
            flag.store(true, std::sync::atomic::Ordering::SeqCst);
        });

        let result = descriptor_relative_replace(
            &workspace.root_fd(),
            &parent,
            std::path::Path::new("config.json"),
            ".config.json.tmp",
            "approved\n",
            "replacement\n",
            Some((&target, &frozen)),
            false,
            &parent.join(".config.json.txn"),
        );
        assert!(
            ran.load(std::sync::atomic::Ordering::SeqCst),
            "race window not exercised"
        );
        assert!(
            matches!(result, Ok(None)),
            "a same-inode content change must report staleness: {result:?}"
        );
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "external\n");
        assert!(!parent.join(".config.json.tmp").exists());
    }

    /// A permission change that lands at the commit boundary is an external
    /// change too: the replace must not restore the old mode over it.
    #[cfg(unix)]
    #[test]
    fn ordinary_replace_refuses_a_mode_change_at_the_commit_boundary() {
        use std::os::unix::fs::PermissionsExt;
        let _serial = OBJECT_BINDING_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let dir = tempfile::tempdir().unwrap();
        let parent = dir.path().canonicalize().unwrap();
        let target = parent.join("file.txt");
        std::fs::write(&target, "approved\n").unwrap();
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o644)).unwrap();
        let workspace = leveler_execution::Workspace::new(&parent).unwrap();
        let raced = target.clone();
        let ran = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = ran.clone();
        arm_hook!(COMMIT_BARRIER, move || {
            std::fs::set_permissions(&raced, std::fs::Permissions::from_mode(0o444)).unwrap();
            flag.store(true, std::sync::atomic::Ordering::SeqCst);
        });

        let result = descriptor_relative_replace(
            &workspace.root_fd(),
            &parent,
            std::path::Path::new("file.txt"),
            ".file.txt.tmp",
            "approved\n",
            "replacement\n",
            None,
            false,
            &parent.join(".file.txt.txn"),
        );
        assert!(
            ran.load(std::sync::atomic::Ordering::SeqCst),
            "race window not exercised"
        );
        assert!(
            matches!(result, Ok(None)),
            "the write must report staleness instead of committing: {result:?}"
        );
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "approved\n");
        assert_eq!(
            std::fs::metadata(&target).unwrap().permissions().mode() & 0o777,
            0o444,
            "the external mode must survive"
        );
        assert!(!parent.join(".file.txt.tmp").exists());
    }

    /// The unracy path still publishes atomically, verifies content, and leaves
    /// no staged name behind.
    #[cfg(unix)]
    #[test]
    fn granted_replace_commits_on_the_verified_object() {
        let dir = tempfile::tempdir().unwrap();
        let parent = dir.path().canonicalize().unwrap();
        let target = parent.join("config.json");
        std::fs::write(&target, "approved\n").unwrap();
        let frozen = leveler_execution::resolve_filesystem_resource(&target).unwrap();
        let workspace = leveler_execution::Workspace::new(&parent).unwrap();

        let replaced = descriptor_relative_replace(
            &workspace.root_fd(),
            &parent,
            std::path::Path::new("config.json"),
            ".config.json.tmp",
            "approved\n",
            "replacement\n",
            Some((&target, &frozen)),
            false,
            &parent.join(".config.json.txn"),
        );
        assert!(replaced.unwrap().is_some());
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "replacement\n");
        assert!(!parent.join(".config.json.tmp").exists());
    }

    /// Phase 3B Case C: a symlink substituted for the approved file must not
    /// redirect the commit outside the workspace.
    #[cfg(unix)]
    #[test]
    fn granted_replace_refuses_a_symlink_substitution() {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir().unwrap();
        let parent = dir.path().canonicalize().unwrap();
        let target = parent.join("config.json");
        std::fs::write(&target, "approved\n").unwrap();
        let frozen = leveler_execution::resolve_filesystem_resource(&target).unwrap();
        let workspace = leveler_execution::Workspace::new(&parent).unwrap();
        let outside = parent.join("outside.txt");
        std::fs::write(&outside, "outside\n").unwrap();
        std::fs::remove_file(&target).unwrap();
        symlink(&outside, &target).unwrap();

        let result = descriptor_relative_replace(
            &workspace.root_fd(),
            &parent,
            std::path::Path::new("config.json"),
            ".config.json.tmp",
            "approved\n",
            "replacement\n",
            Some((&target, &frozen)),
            false,
            &parent.join(".config.json.txn"),
        );
        assert!(
            result.is_err(),
            "NOFOLLOW must refuse the substituted symlink"
        );
        assert_eq!(std::fs::read_to_string(&outside).unwrap(), "outside\n");
        assert!(!parent.join(".config.json.tmp").exists());
    }

    /// Phase 3B Case D: a parent directory renamed away and recreated with a
    /// substitute must not receive the commit. The pinned parent descriptor
    /// keeps the effect on the directory (and object) that was verified.
    #[cfg(unix)]
    #[test]
    fn granted_replace_binds_the_pinned_parent_when_the_path_is_swapped() {
        let _serial = OBJECT_BINDING_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let dir = tempfile::tempdir().unwrap();
        let parent = dir.path().canonicalize().unwrap().join("src");
        std::fs::create_dir(&parent).unwrap();
        let target = parent.join("config.json");
        std::fs::write(&target, "approved\n").unwrap();
        let frozen = leveler_execution::resolve_filesystem_resource(&target).unwrap();
        let workspace = leveler_execution::Workspace::new(&parent).unwrap();
        let moved_parent = parent.with_file_name("src-old");
        let renamed_to = moved_parent.clone();
        let pinned_parent = parent.clone();
        let ran = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = ran.clone();
        arm_hook!(COMMIT_BARRIER, move || {
            std::fs::rename(&pinned_parent, &renamed_to).unwrap();
            std::fs::create_dir(&pinned_parent).unwrap();
            std::fs::write(pinned_parent.join("config.json"), "substitute\n").unwrap();
            flag.store(true, std::sync::atomic::Ordering::SeqCst);
        });

        let result = descriptor_relative_replace(
            &workspace.root_fd(),
            &parent,
            std::path::Path::new("config.json"),
            ".config.json.tmp",
            "approved\n",
            "replacement\n",
            Some((&target, &frozen)),
            false,
            &parent.join(".config.json.txn"),
        );
        assert!(
            ran.load(std::sync::atomic::Ordering::SeqCst),
            "race window not exercised"
        );
        assert!(
            result.is_ok(),
            "the verified object's own directory is still authoritative"
        );
        assert_eq!(
            std::fs::read_to_string(moved_parent.join("config.json")).unwrap(),
            "replacement\n"
        );
        assert_eq!(
            std::fs::read_to_string(parent.join("config.json")).unwrap(),
            "substitute\n"
        );
    }

    /// The object-binding barrier tests share one process-wide rendezvous.
    #[cfg(unix)]
    static OBJECT_BINDING_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// A credential replace must keep the staged file 0600 even when the
    /// destination was broad. Otherwise the new plaintext is visible with the
    /// old mode until the post-commit tightening.
    #[cfg(unix)]
    #[test]
    fn a_private_replace_stages_the_new_plaintext_with_0600() {
        use std::os::unix::fs::PermissionsExt;
        let _serial = OBJECT_BINDING_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let dir = tempfile::tempdir().unwrap();
        let parent = dir.path().canonicalize().unwrap();
        let target = parent.join(".env");
        std::fs::write(
            &target, "OLD=1
",
        )
        .unwrap();
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o644)).unwrap();
        let frozen = leveler_execution::resolve_filesystem_resource(&target).unwrap();
        let workspace = leveler_execution::Workspace::new(&parent).unwrap();
        let root_fd = workspace.root_fd();
        let seen = std::sync::Arc::new(std::sync::Mutex::new(None));
        let observed = seen.clone();
        let staged = parent.join(".env.stage");
        arm_hook!(COMMIT_BARRIER, move || {
            let mode = std::fs::metadata(&staged).unwrap().permissions().mode();
            *observed.lock().unwrap_or_else(|e| e.into_inner()) = Some(mode);
        });

        let replaced = descriptor_relative_replace(
            &root_fd,
            &parent,
            std::path::Path::new(".env"),
            ".env.stage",
            "OLD=1
",
            "NEW=1
",
            Some((&target, &frozen)),
            true,
            &parent.join(".env.txn"),
        )
        .unwrap();
        assert!(replaced.is_some(), "the matching target must commit");
        let staged_mode = seen
            .lock()
            .unwrap()
            .expect("the barrier inspected the stage");
        assert_eq!(
            staged_mode & 0o077,
            0,
            "the staged credential plaintext must be private before the rename"
        );
        assert_eq!(
            std::fs::read_to_string(&target).unwrap(),
            "NEW=1
"
        );
        assert_eq!(
            std::fs::metadata(&target).unwrap().permissions().mode() & 0o077,
            0,
            "the committed credential file must stay private"
        );
    }

    /// Arm the commit rendezvous to move `substitute` over `target`, the exact
    /// substitution a hostile process would attempt.
    #[cfg(unix)]
    fn arm_swap_substitute(
        substitute: std::path::PathBuf,
        target: std::path::PathBuf,
    ) -> std::sync::Arc<std::sync::atomic::AtomicBool> {
        let ran = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = ran.clone();
        arm_hook!(COMMIT_BARRIER, move || {
            std::fs::rename(&substitute, &target).unwrap();
            flag.store(true, std::sync::atomic::Ordering::SeqCst);
        });
        ran
    }

    #[cfg(unix)]
    #[test]
    fn descriptor_commit_refuses_symlinked_parent_and_never_touches_outside() {
        use std::os::unix::fs::symlink;
        let root = std::env::temp_dir().join(format!(
            "leveler-replace-race-{}",
            crate::tools::test_ordinal()
        ));
        let outside = std::env::temp_dir().join(format!(
            "leveler-replace-outside-{}",
            crate::tools::test_ordinal()
        ));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("victim.txt"), "outside").unwrap();
        symlink(&outside, root.join("src")).unwrap();
        let workspace = leveler_execution::Workspace::new(&root).unwrap();
        let root_fd = workspace.root_fd();

        let result = descriptor_relative_replace(
            &root_fd,
            &root,
            std::path::Path::new("src/victim.txt"),
            ".victim.tmp",
            "outside",
            "compromised",
            None,
            false,
            &root.join(".victim.txn"),
        );
        assert!(
            result.is_err(),
            "NOFOLLOW traversal must reject the swapped parent"
        );
        assert_eq!(
            std::fs::read_to_string(outside.join("victim.txt")).unwrap(),
            "outside"
        );
        assert!(!outside.join(".victim.tmp").exists());
        std::fs::remove_file(root.join("src")).ok();
        std::fs::remove_dir_all(root).ok();
        std::fs::remove_dir_all(outside).ok();
    }

    #[cfg(unix)]
    fn reset_editor_hooks() {
        COMMIT_BARRIER.with(|slot| *slot.borrow_mut() = None);
        EXCHANGE_BARRIER.with(|slot| *slot.borrow_mut() = None);
        ROLLBACK_BARRIER.with(|slot| *slot.borrow_mut() = None);
        POST_VERIFY_BARRIER.with(|slot| *slot.borrow_mut() = None);
        UNSUPPORTED_EXCHANGE_ONCE.with(|cell| cell.set(false));
        FAIL_REVERSE_EXCHANGE.with(|cell| cell.set(false));
        FAIL_STAGING_SYNC_ENOSPC.with(|cell| cell.set(false));
        FAIL_JOURNAL_WRITE_ENOSPC.with(|cell| cell.set(false));
    }

    #[cfg(unix)]
    fn fresh_journal() -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("target.txn");
        (dir, path)
    }

    #[cfg(unix)]
    #[test]
    fn exchange_unsupported_is_refused_without_unsafe_fallback() {
        let _serial = OBJECT_BINDING_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        reset_editor_hooks();
        let dir = tempfile::tempdir().unwrap();
        let parent = dir.path().canonicalize().unwrap();
        let target = parent.join("file.txt");
        std::fs::write(&target, "approved\n").unwrap();
        let (_txn_dir, txn_path) = fresh_journal();
        let workspace = leveler_execution::Workspace::new(&parent).unwrap();
        UNSUPPORTED_EXCHANGE_ONCE.with(|cell| cell.set(true));

        let result = descriptor_relative_replace(
            &workspace.root_fd(),
            &parent,
            std::path::Path::new("file.txt"),
            ".file.txt.tmp",
            "approved\n",
            "replacement\n",
            None,
            false,
            &txn_path,
        );
        let error = result.expect_err("unsupported exchange must refuse the dangerous replace");
        assert_eq!(error.kind(), std::io::ErrorKind::Unsupported);
        let message = error.to_string();
        assert!(
            message.contains("atomic rename exchange") || message.contains("RENAME_EXCHANGE"),
            "error must state the missing capability: {message}"
        );
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "approved\n");
        assert!(!parent.join(".file.txt.tmp").exists());
        assert!(!txn_path.exists());
    }

    #[cfg(unix)]
    #[test]
    fn rollback_preserves_external_write_that_lands_after_exchange() {
        let _serial = OBJECT_BINDING_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        reset_editor_hooks();
        let dir = tempfile::tempdir().unwrap();
        let parent = dir.path().canonicalize().unwrap();
        let target = parent.join("file.txt");
        std::fs::write(&target, "approved\n").unwrap();
        let (_txn_dir, txn_path) = fresh_journal();
        let workspace = leveler_execution::Workspace::new(&parent).unwrap();
        let before = target.clone();
        arm_hook!(COMMIT_BARRIER, move || {
            std::fs::write(&before, "external\n").unwrap();
        });
        let after = target.clone();
        arm_hook!(EXCHANGE_BARRIER, move || {
            std::fs::write(&after, "user-new\n").unwrap();
        });

        let result = descriptor_relative_replace(
            &workspace.root_fd(),
            &parent,
            std::path::Path::new("file.txt"),
            ".file.txt.tmp",
            "approved\n",
            "replacement\n",
            None,
            false,
            &txn_path,
        );
        assert!(
            result.is_err(),
            "a write that lands after exchange must not be reported as a clean commit: {result:?}"
        );
        assert_eq!(
            std::fs::read_to_string(&target).unwrap(),
            "user-new\n",
            "the writer's new content must stay at the target"
        );
        let displaced = parent.join(".file.txt.tmp");
        assert!(
            displaced.exists(),
            "the displaced object must be preserved as conflict evidence"
        );
        assert_eq!(std::fs::read_to_string(&displaced).unwrap(), "external\n");
        assert!(!txn_path.exists());
    }

    #[cfg(unix)]
    #[test]
    fn rollback_preserves_third_party_object_swapped_after_exchange() {
        let _serial = OBJECT_BINDING_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        reset_editor_hooks();
        let dir = tempfile::tempdir().unwrap();
        let parent = dir.path().canonicalize().unwrap();
        let target = parent.join("file.txt");
        std::fs::write(&target, "approved\n").unwrap();
        let (_txn_dir, txn_path) = fresh_journal();
        let workspace = leveler_execution::Workspace::new(&parent).unwrap();
        let before = target.clone();
        arm_hook!(COMMIT_BARRIER, move || {
            std::fs::write(&before, "external\n").unwrap();
        });
        let after = target.clone();
        let swap_dir = parent.clone();
        arm_hook!(EXCHANGE_BARRIER, move || {
            let third = swap_dir.join(".third-party-source");
            std::fs::write(&third, "third-party\n").unwrap();
            std::fs::rename(&third, &after).unwrap();
        });

        let result = descriptor_relative_replace(
            &workspace.root_fd(),
            &parent,
            std::path::Path::new("file.txt"),
            ".file.txt.tmp",
            "approved\n",
            "replacement\n",
            None,
            false,
            &txn_path,
        );
        assert!(result.is_err());
        assert_eq!(
            std::fs::read_to_string(&target).unwrap(),
            "third-party\n",
            "rollback must not move away a third-party object that replaced the target"
        );
        assert_eq!(
            std::fs::read_to_string(parent.join(".file.txt.tmp")).unwrap(),
            "external\n",
            "the displaced object is preserved"
        );
        assert!(!txn_path.exists());
    }

    #[cfg(unix)]
    #[test]
    fn reverse_exchange_failure_preserves_evidence_and_retry_recovers() {
        let _serial = OBJECT_BINDING_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        reset_editor_hooks();
        let dir = tempfile::tempdir().unwrap();
        let parent = dir.path().canonicalize().unwrap();
        let target = parent.join("file.txt");
        std::fs::write(&target, "approved\n").unwrap();
        let (_txn_dir, txn_path) = fresh_journal();
        let workspace = leveler_execution::Workspace::new(&parent).unwrap();
        let before = target.clone();
        arm_hook!(COMMIT_BARRIER, move || {
            std::fs::write(&before, "external\n").unwrap();
        });
        FAIL_REVERSE_EXCHANGE.with(|cell| cell.set(true));

        let result = descriptor_relative_replace(
            &workspace.root_fd(),
            &parent,
            std::path::Path::new("file.txt"),
            ".file.txt.tmp",
            "approved\n",
            "replacement\n",
            None,
            false,
            &txn_path,
        );
        let error = result.expect_err("reverse exchange failure must be reported");
        let message = error.to_string();
        assert!(
            message.contains(".file.txt.tmp"),
            "error must name the preserved displaced object: {message}"
        );
        assert!(
            txn_path.exists(),
            "an unrecovered transaction record must stay for restart recovery"
        );
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "replacement\n");
        assert_eq!(
            std::fs::read_to_string(parent.join(".file.txt.tmp")).unwrap(),
            "external\n"
        );

        // The next operation on the same target recovers the pending record
        // before evaluating its own observation.
        let retried = descriptor_relative_replace(
            &workspace.root_fd(),
            &parent,
            std::path::Path::new("file.txt"),
            ".file.txt.tmp2",
            "approved\n",
            "would-overwrite\n",
            None,
            false,
            &txn_path,
        );
        assert!(retried.is_ok());
        assert!(
            retried.unwrap().is_none(),
            "the observation is stale after rollback"
        );
        assert_eq!(
            std::fs::read_to_string(&target).unwrap(),
            "external\n",
            "recovery restores the externally changed content"
        );
        assert!(!parent.join(".file.txt.tmp").exists());
        assert!(!parent.join(".file.txt.tmp2").exists());
        assert!(!txn_path.exists());
    }

    #[cfg(unix)]
    #[test]
    fn temporary_file_modified_before_exchange_is_not_committed() {
        let _serial = OBJECT_BINDING_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        reset_editor_hooks();
        let dir = tempfile::tempdir().unwrap();
        let parent = dir.path().canonicalize().unwrap();
        let target = parent.join("file.txt");
        std::fs::write(&target, "approved\n").unwrap();
        let (_txn_dir, txn_path) = fresh_journal();
        let workspace = leveler_execution::Workspace::new(&parent).unwrap();
        let staged = parent.join(".file.txt.tmp");
        arm_hook!(COMMIT_BARRIER, move || {
            std::fs::write(&staged, "tampered\n").unwrap();
        });

        let result = descriptor_relative_replace(
            &workspace.root_fd(),
            &parent,
            std::path::Path::new("file.txt"),
            ".file.txt.tmp",
            "approved\n",
            "replacement\n",
            None,
            false,
            &txn_path,
        );
        assert!(
            result.is_err(),
            "a staged file modified before exchange must not be reported as committed: {result:?}"
        );
        assert_eq!(
            std::fs::read_to_string(&target).unwrap(),
            "tampered\n",
            "the unexpected content is preserved, not silently reported as our replacement"
        );
        assert_eq!(
            std::fs::read_to_string(parent.join(".file.txt.tmp")).unwrap(),
            "approved\n",
            "the displaced original is preserved as conflict evidence"
        );
        assert!(!txn_path.exists());
    }

    #[cfg(unix)]
    #[test]
    fn external_write_after_exchange_on_approved_path_is_reported() {
        let _serial = OBJECT_BINDING_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        reset_editor_hooks();
        let dir = tempfile::tempdir().unwrap();
        let parent = dir.path().canonicalize().unwrap();
        let target = parent.join("file.txt");
        std::fs::write(&target, "approved\n").unwrap();
        let (_txn_dir, txn_path) = fresh_journal();
        let workspace = leveler_execution::Workspace::new(&parent).unwrap();
        let after = target.clone();
        arm_hook!(EXCHANGE_BARRIER, move || {
            std::fs::write(&after, "user-new\n").unwrap();
        });

        let result = descriptor_relative_replace(
            &workspace.root_fd(),
            &parent,
            std::path::Path::new("file.txt"),
            ".file.txt.tmp",
            "approved\n",
            "replacement\n",
            None,
            false,
            &txn_path,
        );
        assert!(
            result.is_err(),
            "a target modified after exchange must not be reported as committed: {result:?}"
        );
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "user-new\n");
        assert_eq!(
            std::fs::read_to_string(parent.join(".file.txt.tmp")).unwrap(),
            "approved\n",
            "the displaced original is preserved as conflict evidence"
        );
        assert!(!txn_path.exists());
    }

    #[cfg(unix)]
    #[test]
    fn disk_full_while_recording_transaction_preserves_target() {
        let _serial = OBJECT_BINDING_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        reset_editor_hooks();
        let dir = tempfile::tempdir().unwrap();
        let parent = dir.path().canonicalize().unwrap();
        let target = parent.join("file.txt");
        std::fs::write(&target, "approved\n").unwrap();
        let (_txn_dir, txn_path) = fresh_journal();
        let workspace = leveler_execution::Workspace::new(&parent).unwrap();
        FAIL_JOURNAL_WRITE_ENOSPC.with(|cell| cell.set(true));

        let result = descriptor_relative_replace(
            &workspace.root_fd(),
            &parent,
            std::path::Path::new("file.txt"),
            ".file.txt.tmp",
            "approved\n",
            "replacement\n",
            None,
            false,
            &txn_path,
        );
        let error = result.expect_err("a failed transaction record must fail the replace");
        assert_eq!(
            error.raw_os_error(),
            Some(rustix::io::Errno::NOSPC.raw_os_error())
        );
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "approved\n");
        assert!(!parent.join(".file.txt.tmp").exists());
        assert!(!txn_path.exists());
    }

    #[cfg(unix)]
    #[test]
    fn disk_full_during_staging_preserves_target() {
        let _serial = OBJECT_BINDING_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        reset_editor_hooks();
        let dir = tempfile::tempdir().unwrap();
        let parent = dir.path().canonicalize().unwrap();
        let target = parent.join("file.txt");
        std::fs::write(&target, "approved\n").unwrap();
        let (_txn_dir, txn_path) = fresh_journal();
        let workspace = leveler_execution::Workspace::new(&parent).unwrap();
        FAIL_STAGING_SYNC_ENOSPC.with(|cell| cell.set(true));

        let result = descriptor_relative_replace(
            &workspace.root_fd(),
            &parent,
            std::path::Path::new("file.txt"),
            ".file.txt.tmp",
            "approved\n",
            "replacement\n",
            None,
            false,
            &txn_path,
        );
        let error = result.expect_err("ENOSPC during staging must fail the replace");
        assert_eq!(
            error.raw_os_error(),
            Some(rustix::io::Errno::NOSPC.raw_os_error())
        );
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "approved\n");
        assert!(!parent.join(".file.txt.tmp").exists());
        assert!(!txn_path.exists());
    }

    #[cfg(unix)]
    #[test]
    fn ordinary_replace_refuses_git_checkout_version() {
        let _serial = OBJECT_BINDING_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        reset_editor_hooks();
        let dir = tempfile::tempdir().unwrap();
        let parent = dir.path().canonicalize().unwrap();
        let target = parent.join("file.txt");
        std::fs::write(&target, "approved\n").unwrap();
        let (_txn_dir, txn_path) = fresh_journal();
        let workspace = leveler_execution::Workspace::new(&parent).unwrap();
        let replacement_path = parent.join(".checkout-version");
        std::fs::write(&replacement_path, "branch-version\n").unwrap();
        let checkout_target = target.clone();
        arm_hook!(COMMIT_BARRIER, move || {
            std::fs::rename(&replacement_path, &checkout_target).unwrap();
        });

        let result = descriptor_relative_replace(
            &workspace.root_fd(),
            &parent,
            std::path::Path::new("file.txt"),
            ".file.txt.tmp",
            "approved\n",
            "replacement\n",
            None,
            false,
            &txn_path,
        );
        assert!(result.is_err(), "the new checkout version must be refused");
        assert_eq!(
            std::fs::read_to_string(&target).unwrap(),
            "branch-version\n"
        );
        assert!(!parent.join(".file.txt.tmp").exists());
        assert!(!txn_path.exists());
    }

    #[cfg(unix)]
    fn spawn_crash_child(
        scenario: &str,
        parent: &std::path::Path,
        target: &std::path::Path,
        journal: &std::path::Path,
        temp_name: &str,
        expected: &str,
        replacement: &str,
        marker: &std::path::Path,
    ) -> std::process::Child {
        let exe = std::env::current_exe().unwrap();
        std::process::Command::new(exe)
            .args([
                "--exact",
                "workspace::editor::tests::crash_child_worker",
                "--ignored",
                "--nocapture",
                "--test-threads=1",
            ])
            .env("LEVELER_EDITOR_CRASH_SCENARIO", scenario)
            .env("LEVELER_EDITOR_CRASH_ROOT", parent)
            .env("LEVELER_EDITOR_CRASH_TARGET", target)
            .env("LEVELER_EDITOR_CRASH_JOURNAL", journal)
            .env("LEVELER_EDITOR_CRASH_TEMP", temp_name)
            .env("LEVELER_EDITOR_CRASH_EXPECTED", expected)
            .env("LEVELER_EDITOR_CRASH_REPLACEMENT", replacement)
            .env("LEVELER_EDITOR_CRASH_MARKER", marker)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("spawn crash worker")
    }

    #[cfg(unix)]
    fn wait_for_marker_and_kill(mut child: std::process::Child, marker: &std::path::Path) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while !marker.exists() {
            if let Some(status) = child.try_wait().unwrap() {
                panic!("crash worker exited before reaching the barrier: {status}");
            }
            assert!(
                std::time::Instant::now() < deadline,
                "crash worker timed out"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        child.kill().expect("SIGKILL crash worker");
        let status = child.wait().expect("reap crash worker");
        use std::os::unix::process::ExitStatusExt;
        assert_eq!(status.signal(), Some(9), "worker must die by SIGKILL");
    }

    /// Child entry point for the SIGKILL crash-recovery tests. It is ignored
    /// during normal runs and only runs when spawned by a test with the crash
    /// environment variables set.
    #[cfg(unix)]
    #[test]
    #[ignore]
    fn crash_child_worker() {
        let Ok(scenario) = std::env::var("LEVELER_EDITOR_CRASH_SCENARIO") else {
            return;
        };
        let root = std::path::PathBuf::from(std::env::var("LEVELER_EDITOR_CRASH_ROOT").unwrap());
        let target =
            std::path::PathBuf::from(std::env::var("LEVELER_EDITOR_CRASH_TARGET").unwrap());
        let journal =
            std::path::PathBuf::from(std::env::var("LEVELER_EDITOR_CRASH_JOURNAL").unwrap());
        let temp = std::env::var("LEVELER_EDITOR_CRASH_TEMP").unwrap();
        let expected = std::env::var("LEVELER_EDITOR_CRASH_EXPECTED").unwrap();
        let replacement = std::env::var("LEVELER_EDITOR_CRASH_REPLACEMENT").unwrap();
        let marker =
            std::path::PathBuf::from(std::env::var("LEVELER_EDITOR_CRASH_MARKER").unwrap());
        let workspace = leveler_execution::Workspace::new(&root).unwrap();
        match scenario.as_str() {
            "kill_after_exchange_stale" => {
                let before = target.clone();
                arm_hook!(COMMIT_BARRIER, move || {
                    std::fs::write(&before, "external\n").unwrap();
                });
                let ready = marker.clone();
                arm_hook!(EXCHANGE_BARRIER, move || {
                    std::fs::write(&ready, b"ready").unwrap();
                    loop {
                        std::thread::sleep(std::time::Duration::from_secs(60));
                    }
                });
            }
            "kill_after_verify" => {
                let ready = marker.clone();
                arm_hook!(POST_VERIFY_BARRIER, move || {
                    std::fs::write(&ready, b"ready").unwrap();
                    loop {
                        std::thread::sleep(std::time::Duration::from_secs(60));
                    }
                });
            }
            "kill_after_decision" => {
                let ready = marker.clone();
                arm_hook!(DECISION_BARRIER, move || {
                    std::fs::write(&ready, b"ready").unwrap();
                    loop {
                        std::thread::sleep(std::time::Duration::from_secs(60));
                    }
                });
            }
            other => panic!("unknown crash scenario {other}"),
        }
        let _ = descriptor_relative_replace(
            &workspace.root_fd(),
            &root,
            std::path::Path::new("file.txt"),
            &temp,
            &expected,
            &replacement,
            None,
            false,
            &journal,
        );
        panic!("crash worker descriptor returned without reaching the barrier");
    }

    #[cfg(unix)]
    #[test]
    fn sigkill_after_exchange_rolls_back_stale_commit_on_restart() {
        let _serial = OBJECT_BINDING_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        reset_editor_hooks();
        let dir = tempfile::tempdir().unwrap();
        let parent = dir.path().canonicalize().unwrap();
        let target = parent.join("file.txt");
        std::fs::write(&target, "approved\n").unwrap();
        let (marker_dir, marker) = fresh_journal();
        let (_txn_dir, txn_path) = fresh_journal();
        let child = spawn_crash_child(
            "kill_after_exchange_stale",
            &parent,
            &target,
            &txn_path,
            ".file.txt.tmp",
            "approved\n",
            "replacement\n",
            &marker,
        );
        wait_for_marker_and_kill(child, &marker);
        assert!(
            txn_path.exists(),
            "the transaction record must be durable before exchange"
        );
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "replacement\n");
        assert_eq!(
            std::fs::read_to_string(parent.join(".file.txt.tmp")).unwrap(),
            "external\n"
        );

        recover_transaction_file(&txn_path).expect("recover pending replace");
        assert_eq!(
            std::fs::read_to_string(&target).unwrap(),
            "external\n",
            "restart recovery rolls back the unverified stale replace"
        );
        assert!(!parent.join(".file.txt.tmp").exists());
        assert!(!txn_path.exists());
        // Idempotent: a second recovery run is a no-op.
        recover_transaction_file(&txn_path).expect("second recovery is a no-op");
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "external\n");
        drop(marker_dir);
    }

    /// R-06: a matching target is not proof that the exchange displaced the
    /// approved object. When the displaced object is gone, the commit decision
    /// cannot be re-established from object evidence, so recovery must keep
    /// the record and report an unknown result instead of claiming success.
    #[cfg(unix)]
    #[test]
    fn missing_displaced_object_is_unknown_and_keeps_the_record() {
        let _serial = OBJECT_BINDING_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        reset_editor_hooks();
        let dir = tempfile::tempdir().unwrap();
        let parent = dir.path().canonicalize().unwrap();
        let target = parent.join("file.txt");
        std::fs::write(&target, "approved\n").unwrap();
        let (marker_dir, marker) = fresh_journal();
        let (_txn_dir, txn_path) = fresh_journal();
        let child = spawn_crash_child(
            "kill_after_exchange_stale",
            &parent,
            &target,
            &txn_path,
            ".file.txt.tmp",
            "approved\n",
            "replacement\n",
            &marker,
        );
        wait_for_marker_and_kill(child, &marker);
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "replacement\n");
        // The external deletion of the displaced object leaves no evidence
        // that the object removed by the exchange was the approved version.
        std::fs::remove_file(parent.join(".file.txt.tmp")).unwrap();

        let outcome = recover_transaction_file(&txn_path)
            .expect("reading the record is not itself a failure");
        let TransactionRecovery::Unresolved { reason } = outcome else {
            panic!("a missing displaced object must not be settled as committed: {outcome:?}");
        };
        assert!(
            reason.contains("unknown") || reason.contains("cannot be verified"),
            "the result must say the outcome is unknown: {reason}"
        );
        assert!(
            txn_path.exists(),
            "the unresolved record must be kept for an explicit decision"
        );
        assert_eq!(
            std::fs::read_to_string(&target).unwrap(),
            "replacement\n",
            "recovery must not modify the target it cannot verify"
        );

        // The unresolved record blocks the next automatic replacement instead
        // of silently treating it as a clean predecessor.
        let workspace = leveler_execution::Workspace::new(&parent).unwrap();
        let blocked = descriptor_relative_replace(
            &workspace.root_fd(),
            &parent,
            std::path::Path::new("file.txt"),
            ".file.txt.tmp2",
            "replacement\n",
            "next\n",
            None,
            false,
            &txn_path,
        );
        assert!(
            blocked.is_err(),
            "the unresolved record must block automatic replacement: {blocked:?}"
        );
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "replacement\n");

        // Explicit user decision: accept the current content by retiring the
        // record. Writes then resume normally.
        std::fs::remove_file(&txn_path).unwrap();
        let resumed = descriptor_relative_replace(
            &workspace.root_fd(),
            &parent,
            std::path::Path::new("file.txt"),
            ".file.txt.tmp3",
            "replacement\n",
            "next\n",
            None,
            false,
            &txn_path,
        );
        assert!(resumed.unwrap().is_some());
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "next\n");
        assert!(!txn_path.exists());
        drop(marker_dir);
    }

    /// A durable verified decision is authoritative on its own. Even if the
    /// displaced object is afterwards removed, recovery must complete the
    /// commit rather than downgrade it to unknown.
    #[cfg(unix)]
    #[test]
    fn a_durable_verified_decision_survives_losing_the_displaced_object() {
        let _serial = OBJECT_BINDING_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        reset_editor_hooks();
        let dir = tempfile::tempdir().unwrap();
        let parent = dir.path().canonicalize().unwrap();
        let target = parent.join("file.txt");
        std::fs::write(&target, "approved\n").unwrap();
        let (marker_dir, marker) = fresh_journal();
        let (_txn_dir, txn_path) = fresh_journal();
        let child = spawn_crash_child(
            "kill_after_decision",
            &parent,
            &target,
            &txn_path,
            ".file.txt.tmp",
            "approved\n",
            "replacement\n",
            &marker,
        );
        wait_for_marker_and_kill(child, &marker);
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "replacement\n");
        let body: ReplaceTransaction =
            serde_json::from_slice(&std::fs::read(&txn_path).unwrap()).unwrap();
        assert_eq!(body.phase, TransactionPhase::Verified);
        std::fs::remove_file(parent.join(".file.txt.tmp")).unwrap();

        let outcome = recover_transaction_file(&txn_path).expect("recover a verified decision");
        assert_eq!(outcome, TransactionRecovery::Committed);
        assert!(!txn_path.exists(), "a settled record is removed");
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "replacement\n");
        drop(marker_dir);
    }

    /// A rollback interrupted after its reverse exchange must be recognized as
    /// rolled back, not as an unrelated conflict, and must not leave the
    /// staged object behind.
    #[cfg(unix)]
    #[test]
    fn recovery_recognizes_an_interrupted_rollback_and_removes_only_staged_content() {
        let _serial = OBJECT_BINDING_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        reset_editor_hooks();
        let dir = tempfile::tempdir().unwrap();
        let parent = dir.path().canonicalize().unwrap();
        let target = parent.join("file.txt");
        std::fs::write(&target, "approved\n").unwrap();
        let (marker_dir, marker) = fresh_journal();
        let (_txn_dir, txn_path) = fresh_journal();
        let child = spawn_crash_child(
            "kill_after_exchange_stale",
            &parent,
            &target,
            &txn_path,
            ".file.txt.tmp",
            "approved\n",
            "replacement\n",
            &marker,
        );
        wait_for_marker_and_kill(child, &marker);
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "replacement\n");
        // Complete the reverse exchange the crashed rollback would have run.
        let directory = std::fs::File::open(&parent).unwrap();
        reverse_exchange(
            &directory,
            ".file.txt.tmp",
            std::ffi::OsStr::new("file.txt"),
        )
        .expect("reverse exchange");
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "external\n");
        assert_eq!(
            std::fs::read_to_string(parent.join(".file.txt.tmp")).unwrap(),
            "replacement\n"
        );

        let outcome = recover_transaction_file(&txn_path).expect("recover interrupted rollback");
        assert_eq!(outcome, TransactionRecovery::RolledBack);
        assert!(!parent.join(".file.txt.tmp").exists());
        assert!(!txn_path.exists());
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "external\n");
        drop(marker_dir);
    }

    /// A recovery ENOSPC keeps the record and the rollback remains retryable.
    #[cfg(unix)]
    #[test]
    fn recovery_reverse_exchange_failure_keeps_the_record_for_retry() {
        let _serial = OBJECT_BINDING_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        reset_editor_hooks();
        let dir = tempfile::tempdir().unwrap();
        let parent = dir.path().canonicalize().unwrap();
        let target = parent.join("file.txt");
        std::fs::write(&target, "approved\n").unwrap();
        let (marker_dir, marker) = fresh_journal();
        let (_txn_dir, txn_path) = fresh_journal();
        let child = spawn_crash_child(
            "kill_after_exchange_stale",
            &parent,
            &target,
            &txn_path,
            ".file.txt.tmp",
            "approved\n",
            "replacement\n",
            &marker,
        );
        wait_for_marker_and_kill(child, &marker);
        FAIL_REVERSE_EXCHANGE.with(|cell| cell.set(true));
        let error = recover_transaction_file(&txn_path)
            .expect_err("an ENOSPC during recovery must be reported");
        assert!(error.to_string().contains("could not be rolled back"));
        assert!(txn_path.exists(), "the record must stay for a retry");
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "replacement\n");
        assert_eq!(
            std::fs::read_to_string(parent.join(".file.txt.tmp")).unwrap(),
            "external\n"
        );

        let retried = recover_transaction_file(&txn_path).expect("retry the rollback");
        assert_eq!(retried, TransactionRecovery::RolledBack);
        assert!(!txn_path.exists());
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "external\n");
        assert!(!parent.join(".file.txt.tmp").exists());
        drop(marker_dir);
    }

    /// If persisting the verified decision fails (ENOSPC), the live call must
    /// not claim a durable commit, but the objects still prove the decision:
    /// recovery completes it from the displaced object.
    #[cfg(unix)]
    #[test]
    fn a_failed_decision_write_stays_recoverable_and_never_fakes_success() {
        let _serial = OBJECT_BINDING_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        reset_editor_hooks();
        let dir = tempfile::tempdir().unwrap();
        let parent = dir.path().canonicalize().unwrap();
        let target = parent.join("file.txt");
        std::fs::write(&target, "approved\n").unwrap();
        let (_txn_dir, txn_path) = fresh_journal();
        let workspace = leveler_execution::Workspace::new(&parent).unwrap();
        arm_hook!(POST_VERIFY_BARRIER, move || {
            FAIL_JOURNAL_WRITE_ENOSPC.with(|cell| cell.set(true));
        });
        let result = descriptor_relative_replace(
            &workspace.root_fd(),
            &parent,
            std::path::Path::new("file.txt"),
            ".file.txt.tmp",
            "approved\n",
            "replacement\n",
            None,
            false,
            &txn_path,
        );
        let error = result.expect_err("an unpersisted decision must not be reported as success");
        assert!(error.to_string().contains("could not be persisted"));
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "replacement\n");
        assert_eq!(
            std::fs::read_to_string(parent.join(".file.txt.tmp")).unwrap(),
            "approved\n"
        );
        assert!(txn_path.exists());

        let outcome = recover_transaction_file(&txn_path).expect("recover the verified object");
        assert_eq!(outcome, TransactionRecovery::Committed);
        assert!(!txn_path.exists());
        assert!(!parent.join(".file.txt.tmp").exists());
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "replacement\n");
    }

    /// A permission change to the displaced object after a crash is external
    /// content too: the rollback restores it and preserves its mode.
    #[cfg(unix)]
    #[test]
    fn recovery_preserves_a_changed_displaced_object() {
        use std::os::unix::fs::PermissionsExt;
        let _serial = OBJECT_BINDING_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        reset_editor_hooks();
        let dir = tempfile::tempdir().unwrap();
        let parent = dir.path().canonicalize().unwrap();
        let target = parent.join("file.txt");
        std::fs::write(&target, "approved\n").unwrap();
        let (marker_dir, marker) = fresh_journal();
        let (_txn_dir, txn_path) = fresh_journal();
        let child = spawn_crash_child(
            "kill_after_exchange_stale",
            &parent,
            &target,
            &txn_path,
            ".file.txt.tmp",
            "approved\n",
            "replacement\n",
            &marker,
        );
        wait_for_marker_and_kill(child, &marker);
        let displaced = parent.join(".file.txt.tmp");
        std::fs::set_permissions(&displaced, std::fs::Permissions::from_mode(0o600)).unwrap();

        let outcome = recover_transaction_file(&txn_path).expect("recover the rollback");
        assert_eq!(outcome, TransactionRecovery::RolledBack);
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "external\n");
        assert_eq!(
            std::fs::metadata(&target).unwrap().permissions().mode() & 0o777,
            0o600,
            "the external mode survives the rollback"
        );
        assert!(!displaced.exists());
        assert!(!txn_path.exists());
        drop(marker_dir);
    }

    #[cfg(unix)]
    #[test]
    fn sigkill_after_verify_before_cleanup_finalizes_without_recommit() {
        let _serial = OBJECT_BINDING_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        reset_editor_hooks();
        let dir = tempfile::tempdir().unwrap();
        let parent = dir.path().canonicalize().unwrap();
        let target = parent.join("file.txt");
        std::fs::write(&target, "approved\n").unwrap();
        let (marker_dir, marker) = fresh_journal();
        let (_txn_dir, txn_path) = fresh_journal();
        let child = spawn_crash_child(
            "kill_after_verify",
            &parent,
            &target,
            &txn_path,
            ".file.txt.tmp",
            "approved\n",
            "replacement\n",
            &marker,
        );
        wait_for_marker_and_kill(child, &marker);
        assert!(txn_path.exists());
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "replacement\n");
        assert_eq!(
            std::fs::read_to_string(parent.join(".file.txt.tmp")).unwrap(),
            "approved\n"
        );

        recover_transaction_file(&txn_path).expect("recover verified commit");
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "replacement\n");
        assert!(!parent.join(".file.txt.tmp").exists());
        assert!(!txn_path.exists());

        let workspace = leveler_execution::Workspace::new(&parent).unwrap();
        let stale = descriptor_relative_replace(
            &workspace.root_fd(),
            &parent,
            std::path::Path::new("file.txt"),
            ".file.txt.tmp2",
            "approved\n",
            "should-not-apply\n",
            None,
            false,
            &txn_path,
        );
        assert!(matches!(stale, Ok(None)));
        assert_eq!(
            std::fs::read_to_string(&target).unwrap(),
            "replacement\n",
            "the committed result is not re-applied or overwritten"
        );
        drop(marker_dir);
    }

    #[cfg(unix)]
    #[test]
    fn startup_recovery_scans_home_transactions() {
        let _serial = OBJECT_BINDING_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        reset_editor_hooks();
        let dir = tempfile::tempdir().unwrap();
        let parent = dir.path().canonicalize().unwrap();
        let target = parent.join("file.txt");
        std::fs::write(&target, "approved\n").unwrap();
        let home_dir = tempfile::tempdir().unwrap();
        let environment = leveler_core::EnvSnapshot::new(
            [(
                std::ffi::OsString::from("LEVELER_HOME"),
                home_dir.path().as_os_str().to_owned(),
            )],
            parent.clone(),
            std::env::temp_dir(),
        );
        let txn_path = leveler_project::layout::target_transaction_path(&environment, &target);
        let (marker_dir, marker) = fresh_journal();
        let child = spawn_crash_child(
            "kill_after_exchange_stale",
            &parent,
            &target,
            &txn_path,
            ".file.txt.tmp",
            "approved\n",
            "replacement\n",
            &marker,
        );
        wait_for_marker_and_kill(child, &marker);
        assert!(txn_path.exists());
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "replacement\n");

        let outcome = super::recover_pending_file_transactions(&environment);
        assert_eq!(outcome.recovered, 1, "one pending record: {outcome:?}");
        assert!(outcome.failures.is_empty(), "{outcome:?}");
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "external\n");
        assert!(!txn_path.exists());
        drop(marker_dir);
    }

    #[cfg(unix)]
    #[test]
    fn crash_recovery_refuses_a_replaced_parent_directory() {
        let _serial = OBJECT_BINDING_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        reset_editor_hooks();
        let dir = tempfile::tempdir().unwrap();
        let parent = dir.path().canonicalize().unwrap().join("ws");
        std::fs::create_dir(&parent).unwrap();
        let target = parent.join("file.txt");
        std::fs::write(&target, "approved\n").unwrap();
        let (marker_dir, marker) = fresh_journal();
        let (_txn_dir, txn_path) = fresh_journal();
        let child = spawn_crash_child(
            "kill_after_exchange_stale",
            &parent,
            &target,
            &txn_path,
            ".file.txt.tmp",
            "approved\n",
            "replacement\n",
            &marker,
        );
        wait_for_marker_and_kill(child, &marker);

        let moved = parent.with_file_name("ws-old");
        std::fs::rename(&parent, &moved).unwrap();
        std::fs::create_dir(&parent).unwrap();
        std::fs::write(&target, "attacker\n").unwrap();

        let result = recover_transaction_file(&txn_path);
        assert!(
            result.is_err(),
            "recovery must refuse a recreated parent directory: {result:?}"
        );
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "attacker\n");
        assert!(!parent.join(".file.txt.tmp").exists());
        assert!(txn_path.exists(), "the unapplied record is kept");
        assert_eq!(
            std::fs::read_to_string(moved.join("file.txt")).unwrap(),
            "replacement\n",
            "the original directory is untouched"
        );
        drop(marker_dir);
    }

    #[cfg(unix)]
    #[test]
    fn crash_recovery_preserves_content_written_after_crash() {
        let _serial = OBJECT_BINDING_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        reset_editor_hooks();
        let dir = tempfile::tempdir().unwrap();
        let parent = dir.path().canonicalize().unwrap();
        let target = parent.join("file.txt");
        std::fs::write(&target, "approved\n").unwrap();
        let (marker_dir, marker) = fresh_journal();
        let (_txn_dir, txn_path) = fresh_journal();
        let child = spawn_crash_child(
            "kill_after_exchange_stale",
            &parent,
            &target,
            &txn_path,
            ".file.txt.tmp",
            "approved\n",
            "replacement\n",
            &marker,
        );
        wait_for_marker_and_kill(child, &marker);
        std::fs::write(&target, "user-new\n").unwrap();

        let result = recover_transaction_file(&txn_path);
        assert!(
            result.is_err(),
            "recovery must refuse to clobber content written after the crash: {result:?}"
        );
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "user-new\n");
        assert_eq!(
            std::fs::read_to_string(parent.join(".file.txt.tmp")).unwrap(),
            "external\n",
            "the displaced object stays available as conflict evidence"
        );
        drop(marker_dir);
    }

    // ── Windows transactional write races and crash recovery ────────────────

    #[cfg(windows)]
    struct WindowsTxFixture {
        _temp: tempfile::TempDir,
        home: std::path::PathBuf,
        repo: std::path::PathBuf,
        env: leveler_core::EnvSnapshot,
    }

    #[cfg(windows)]
    impl WindowsTxFixture {
        fn new() -> Self {
            let temp = tempfile::tempdir().unwrap();
            let home = temp.path().join("home");
            let repo = temp.path().join("repo");
            std::fs::create_dir_all(&home).unwrap();
            std::fs::create_dir_all(&repo).unwrap();
            let repo = repo.canonicalize().unwrap();
            let env = leveler_core::EnvSnapshot::new(
                vec![(
                    std::ffi::OsString::from("LEVELER_HOME"),
                    home.as_os_str().to_os_string(),
                )],
                repo.clone(),
                temp.path().to_path_buf(),
            );
            Self {
                _temp: temp,
                home,
                repo,
                env,
            }
        }

        fn target(&self, relative: &str) -> std::path::PathBuf {
            self.repo.join(relative)
        }

        fn journal(&self, relative: &str) -> std::path::PathBuf {
            leveler_project::layout::target_transaction_path(&self.env, &self.target(relative))
        }

        fn replace(
            &self,
            relative: &str,
            expected: &str,
            replacement: &str,
        ) -> std::io::Result<Option<std::fs::Permissions>> {
            self.replace_as(relative, expected, replacement, false)
        }

        fn replace_as(
            &self,
            relative: &str,
            expected: &str,
            replacement: &str,
            private: bool,
        ) -> std::io::Result<Option<std::fs::Permissions>> {
            let target = self.target(relative);
            let workspace = leveler_execution::Workspace::new(&self.repo).unwrap();
            let context =
                open_windows_replace_context(&workspace.root_dir(), std::path::Path::new(relative))
                    .unwrap();
            let journal = leveler_project::layout::target_transaction_path(&self.env, &target);
            if private {
                windows_capability_replace_secret(
                    context,
                    &self.repo,
                    &journal,
                    &target,
                    expected,
                    replacement,
                    None,
                )
            } else {
                windows_capability_replace(
                    context,
                    &self.repo,
                    &journal,
                    &target,
                    expected,
                    replacement,
                    None,
                )
            }
        }

        fn create(&self, relative: &str, content: &str, private: bool) -> std::io::Result<bool> {
            let target = self.target(relative);
            let workspace = leveler_execution::Workspace::new(&self.repo).unwrap();
            let context =
                open_windows_replace_context(&workspace.root_dir(), std::path::Path::new(relative))
                    .unwrap();
            let journal = leveler_project::layout::target_transaction_path(&self.env, &target);
            if private {
                windows_capability_create_secret(
                    context, &self.repo, &journal, &target, content, None,
                )
            } else {
                windows_capability_create_plain(
                    context, &self.repo, &journal, &target, content, None,
                )
            }
        }

        fn recover(&self) -> PendingFileRecovery {
            recover_pending_file_transactions(&self.env)
        }

        fn stray_siblings(&self) -> Vec<String> {
            fn walk(root: &std::path::Path, out: &mut Vec<String>) {
                let Ok(entries) = std::fs::read_dir(root) else {
                    return;
                };
                for entry in entries.flatten() {
                    let path = entry.path();
                    let name = entry.file_name().to_string_lossy().into_owned();
                    if name.ends_with(".leveler-tmp") || name.ends_with(".leveler-bak") {
                        out.push(name);
                    }
                    if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                        walk(&path, out);
                    }
                }
            }
            let mut out = Vec::new();
            walk(&self.repo, &mut out);
            out.sort();
            out
        }
    }

    #[cfg(windows)]
    fn windows_commit_point_from_name(name: &str) -> WindowsCommitPoint {
        match name {
            "JournalPrepared" => WindowsCommitPoint::JournalPrepared,
            "StagedCreated" => WindowsCommitPoint::StagedCreated,
            "StagedWritten" => WindowsCommitPoint::StagedWritten,
            "CommitBoundary" => WindowsCommitPoint::CommitBoundary,
            "BeforeMoveAside" => WindowsCommitPoint::BeforeMoveAside,
            "MovedAside" => WindowsCommitPoint::MovedAside,
            "Published" => WindowsCommitPoint::Published,
            "VerifiedJournal" => WindowsCommitPoint::VerifiedJournal,
            other => panic!("unknown Windows commit point {other}"),
        }
    }

    #[cfg(windows)]
    fn arm_windows_point_action(point: WindowsCommitPoint, action: impl FnOnce() + 'static) {
        let action = std::cell::RefCell::new(Some(Box::new(action) as Box<dyn FnOnce()>));
        WINDOWS_POINT_HOOK.with(|slot| {
            *slot.borrow_mut() = Some(Box::new(move |reached| {
                if reached == point
                    && let Some(run) = action.borrow_mut().take()
                {
                    run();
                }
            }));
        });
    }

    #[cfg(windows)]
    fn arm_windows_journal_failure(stage: &'static str) {
        WINDOWS_FAIL_JOURNAL_ONCE.with(|slot| *slot.borrow_mut() = Some(stage));
    }

    #[cfg(windows)]
    fn arm_windows_staging_failure(stage: &'static str) {
        WINDOWS_FAIL_STAGING_ONCE.with(|slot| *slot.borrow_mut() = Some(stage));
    }

    #[cfg(windows)]
    fn spawn_windows_tx_child(config: &serde_json::Value) -> std::process::Output {
        let exe = std::env::current_exe().unwrap();
        std::process::Command::new(exe)
            .args([
                "--exact",
                "workspace::editor::tests::windows_tx_child_helper",
                "--ignored",
                "--nocapture",
            ])
            .env(
                "LEVELER_WINDOWS_TX_CHILD",
                serde_json::to_string(config).unwrap(),
            )
            .stdin(std::process::Stdio::null())
            .output()
            .expect("spawn crash child")
    }

    #[cfg(windows)]
    fn crash_windows_operation(
        fixture: &WindowsTxFixture,
        relative: &str,
        operation: &str,
        content: &str,
        expected: &str,
        replacement: &str,
        point: WindowsCommitPoint,
        private: bool,
    ) -> std::path::PathBuf {
        let marker = fixture
            ._temp
            .path()
            .join(format!("marker-{}.txt", leveler_core::new_uuid_string()));
        let config = serde_json::json!({
            "action": "crash",
            "operation": operation,
            "repo": fixture.repo.to_string_lossy(),
            "home": fixture.home.to_string_lossy(),
            "temp_dir": fixture._temp.path().to_string_lossy(),
            "relative": relative,
            "content": content,
            "expected": expected,
            "replacement": replacement,
            "point": format!("{point:?}"),
            "private": private,
            "marker": marker.to_string_lossy(),
        });
        let output = spawn_windows_tx_child(&config);
        assert!(
            !output.status.success(),
            "child must terminate at {point:?}; stdout={} stderr={}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            marker.exists(),
            "crash point {point:?} was not reached; stdout={} stderr={}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        marker
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "child helper for Windows transactional write tests"]
    fn windows_tx_child_helper() {
        let Ok(raw) = std::env::var("LEVELER_WINDOWS_TX_CHILD") else {
            return;
        };
        let config: serde_json::Value = serde_json::from_str(&raw).unwrap();
        let action = config["action"].as_str().unwrap();
        let repo = std::path::PathBuf::from(config["repo"].as_str().unwrap());
        let home = std::path::PathBuf::from(config["home"].as_str().unwrap());
        let temp_dir = std::path::PathBuf::from(config["temp_dir"].as_str().unwrap());
        let env = leveler_core::EnvSnapshot::new(
            vec![(
                std::ffi::OsString::from("LEVELER_HOME"),
                home.as_os_str().to_os_string(),
            )],
            repo.clone(),
            temp_dir,
        );
        match action {
            "crash" => {
                let relative = config["relative"].as_str().unwrap();
                let point = windows_commit_point_from_name(config["point"].as_str().unwrap());
                let marker = std::path::PathBuf::from(config["marker"].as_str().unwrap());
                WINDOWS_POINT_HOOK.with(|slot| {
                    *slot.borrow_mut() = Some(Box::new(move |reached| {
                        if reached == point {
                            let _ = std::fs::write(&marker, format!("{reached:?}"));
                            std::process::abort();
                        }
                    }));
                });
                let target = repo.join(relative);
                let workspace = leveler_execution::Workspace::new(&repo).unwrap();
                let context = open_windows_replace_context(
                    &workspace.root_dir(),
                    std::path::Path::new(relative),
                )
                .unwrap();
                let journal = leveler_project::layout::target_transaction_path(&env, &target);
                let operation = config["operation"].as_str().unwrap();
                let result = match operation {
                    "replace" => windows_capability_replace(
                        context,
                        &repo,
                        &journal,
                        &target,
                        config["expected"].as_str().unwrap(),
                        config["replacement"].as_str().unwrap(),
                        None,
                    )
                    .map(|_| ()),
                    "replace_secret" => windows_capability_replace_secret(
                        context,
                        &repo,
                        &journal,
                        &target,
                        config["expected"].as_str().unwrap(),
                        config["replacement"].as_str().unwrap(),
                        None,
                    )
                    .map(|_| ()),
                    "create" => windows_capability_create_plain(
                        context,
                        &repo,
                        &journal,
                        &target,
                        config["content"].as_str().unwrap(),
                        None,
                    )
                    .map(|_| ()),
                    "create_secret" => windows_capability_create_secret(
                        context,
                        &repo,
                        &journal,
                        &target,
                        config["content"].as_str().unwrap(),
                        None,
                    )
                    .map(|_| ()),
                    other => panic!("unknown child operation {other}"),
                };
                panic!("crash point {point:?} was not reached; operation finished: {result:?}");
            }
            "recover" => {
                if let Some(ready) = config["ready_file"].as_str() {
                    let _ = std::fs::write(ready, "ready");
                }
                let outcome = recover_pending_file_transactions(&env);
                let summary = serde_json::json!({
                    "recovered": outcome.recovered,
                    "committed": outcome.committed,
                    "rolled_back": outcome.rolled_back,
                    "unresolved": outcome.unresolved,
                    "failures": outcome.failures,
                });
                std::fs::write(
                    config["result_file"].as_str().unwrap(),
                    serde_json::to_vec(&summary).unwrap(),
                )
                .unwrap();
            }
            "replace_locked" => {
                let relative = config["relative"].as_str().unwrap();
                let target = repo.join(relative);
                let lock_path = leveler_project::layout::target_lock_path(&env, &target);
                let _lock = TargetLock::acquire(lock_path).unwrap();
                let workspace = leveler_execution::Workspace::new(&repo).unwrap();
                let context = open_windows_replace_context(
                    &workspace.root_dir(),
                    std::path::Path::new(relative),
                )
                .unwrap();
                let journal = leveler_project::layout::target_transaction_path(&env, &target);
                let outcome = match windows_capability_replace(
                    context,
                    &repo,
                    &journal,
                    &target,
                    config["expected"].as_str().unwrap(),
                    config["replacement"].as_str().unwrap(),
                    None,
                ) {
                    Ok(Some(_)) => "written",
                    Ok(None) => "stale",
                    Err(_) => "error",
                };
                std::fs::write(config["result_file"].as_str().unwrap(), outcome).unwrap();
            }
            other => panic!("unknown child action {other}"),
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_replace_blocks_external_rename_delete_and_replace_at_commit_boundary() {
        let fixture = WindowsTxFixture::new();
        let target = fixture.target("file.txt");
        std::fs::write(&target, "approved\n").unwrap();
        let external = fixture.repo.join("intruder.txt");
        std::fs::write(&external, "intruder\n").unwrap();
        let outcomes = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let recorded = outcomes.clone();
        let raced_target = target.clone();
        let raced_external = external.clone();
        arm_windows_point_action(WindowsCommitPoint::CommitBoundary, move || {
            let rename = std::fs::rename(&raced_external, &raced_target);
            let delete = std::fs::remove_file(&raced_target);
            let write = std::fs::write(&raced_target, "external-write\n");
            let replace = leveler_win_confine::replace_private_file(&raced_external, &raced_target);
            recorded.lock().unwrap().extend([
                format!("rename={}", if rename.is_ok() { "ok" } else { "denied" }),
                format!("delete={}", if delete.is_ok() { "ok" } else { "denied" }),
                format!("write={}", if write.is_ok() { "ok" } else { "denied" }),
                format!("replace={}", if replace.is_ok() { "ok" } else { "denied" }),
            ]);
        });
        let result = fixture
            .replace("file.txt", "approved\n", "replacement\n")
            .unwrap();
        assert!(result.is_some(), "the uncontended commit must succeed");
        let recorded = outcomes.lock().unwrap().clone();
        assert_eq!(recorded.len(), 4);
        for entry in &recorded {
            assert!(
                entry.ends_with("=denied"),
                "a commit-boundary external mutation succeeded: {recorded:?}"
            );
        }
        assert_eq!(
            std::fs::read_to_string(&target).unwrap(),
            "replacement\n",
            "only our verified replacement owns the target"
        );
        assert_eq!(
            std::fs::read_to_string(&external).unwrap(),
            "intruder\n",
            "the external object was never consumed"
        );
        assert!(!fixture.journal("file.txt").exists());
        assert!(fixture.stray_siblings().is_empty());
    }

    #[cfg(windows)]
    #[test]
    fn windows_replace_readonly_change_is_stale_and_initial_readonly_is_preserved() {
        let fixture = WindowsTxFixture::new();
        let target = fixture.target("file.txt");
        std::fs::write(&target, "approved\n").unwrap();
        let changed = std::sync::Arc::new(std::sync::Mutex::new(None));
        let flag = changed.clone();
        let raced_target = target.clone();
        arm_windows_point_action(WindowsCommitPoint::CommitBoundary, move || {
            let mut permissions = std::fs::metadata(&raced_target).unwrap().permissions();
            permissions.set_readonly(true);
            let result = std::fs::set_permissions(&raced_target, permissions);
            *flag.lock().unwrap() = Some(result.is_ok());
        });
        let result = fixture
            .replace("file.txt", "approved\n", "replacement\n")
            .unwrap();
        let external_changed = changed.lock().unwrap().unwrap();
        if external_changed {
            assert!(
                result.is_none(),
                "a readonly attribute change at the boundary must make the replace stale"
            );
            assert_eq!(
                std::fs::read_to_string(&target).unwrap(),
                "approved\n",
                "the user's file must keep its content and readonly state"
            );
            assert!(std::fs::metadata(&target).unwrap().permissions().readonly());
        } else {
            assert!(
                result.is_some(),
                "the commit proceeds when the attribute change was denied"
            );
            assert_eq!(std::fs::read_to_string(&target).unwrap(), "replacement\n");
        }
        assert!(!fixture.journal("file.txt").exists());
        assert!(fixture.stray_siblings().is_empty());

        // A file that was readonly before the write keeps that mode through
        // the commit (the staged object inherits the verified permissions).
        let readonly_target = fixture.target("readonly.txt");
        std::fs::write(&readonly_target, "old\n").unwrap();
        let mut permissions = std::fs::metadata(&readonly_target).unwrap().permissions();
        permissions.set_readonly(true);
        std::fs::set_permissions(&readonly_target, permissions).unwrap();
        let result = fixture.replace("readonly.txt", "old\n", "new\n").unwrap();
        assert!(result.is_some());
        assert_eq!(std::fs::read_to_string(&readonly_target).unwrap(), "new\n");
        assert!(
            std::fs::metadata(&readonly_target)
                .unwrap()
                .permissions()
                .readonly()
        );
        assert!(!fixture.journal("readonly.txt").exists());
    }

    #[cfg(windows)]
    fn powershell_acl_summary(path: &std::path::Path) -> String {
        let escaped = path.to_string_lossy().replace('\'', "''");
        let script = format!(
            "$acl = Get-Acl -LiteralPath '{escaped}'; \
             \"protected=$($acl.AreAccessRulesProtected);count=$($acl.Access.Count)\""
        );
        let output = std::process::Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-Command", &script])
            .output()
            .expect("run PowerShell ACL query");
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    }

    #[cfg(windows)]
    #[test]
    fn windows_replace_preserves_a_dacl_changed_at_the_commit_boundary() {
        let fixture = WindowsTxFixture::new();
        let target = fixture.target("protected.txt");
        std::fs::write(&target, "approved\n").unwrap();
        let username = std::env::var("USERNAME").unwrap_or_else(|_| "code".to_string());
        let raced = target.clone();
        let applied = std::sync::Arc::new(std::sync::Mutex::new(None));
        let flag = applied.clone();
        let user = username.clone();
        arm_windows_point_action(WindowsCommitPoint::CommitBoundary, move || {
            let grant = format!("{user}:(F)");
            let status = std::process::Command::new("icacls.exe")
                .arg(&raced)
                .args(["/inheritance:r", "/grant:r", &grant])
                .status()
                .expect("run icacls");
            *flag.lock().unwrap() = Some(status.success());
        });
        let result = fixture
            .replace("protected.txt", "approved\n", "replacement\n")
            .unwrap();
        assert!(result.is_some());
        let acl_applied = applied.lock().unwrap().unwrap();
        assert!(acl_applied, "icacls must apply the external DACL change");
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "replacement\n");
        let summary = powershell_acl_summary(&target);
        assert!(
            summary.contains("protected=True") && summary.contains("count=1"),
            "the committed object must keep the protected owner-only DACL, got {summary}"
        );
        assert!(!fixture.journal("protected.txt").exists());
    }

    #[cfg(windows)]
    #[test]
    fn windows_replace_parent_rename_at_boundary_is_denied() {
        let fixture = WindowsTxFixture::new();
        std::fs::create_dir_all(fixture.repo.join("src")).unwrap();
        let target = fixture.target("src/lib.rs");
        std::fs::write(&target, "old\n").unwrap();
        let denied = std::sync::Arc::new(std::sync::Mutex::new(None));
        let flag = denied.clone();
        let parent = fixture.repo.join("src");
        let moved = fixture.repo.join("src-moved");
        let moved_in_hook = moved.clone();
        arm_windows_point_action(WindowsCommitPoint::CommitBoundary, move || {
            let result = std::fs::rename(&parent, &moved_in_hook);
            *flag.lock().unwrap() = Some(result.is_err());
        });
        let result = fixture.replace("src/lib.rs", "old\n", "new\n").unwrap();
        assert!(result.is_some());
        assert_eq!(*denied.lock().unwrap(), Some(true));
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "new\n");
        assert!(fixture.repo.join("src").is_dir());
        assert!(!moved.exists());
    }

    #[cfg(windows)]
    #[test]
    fn windows_replace_git_checkout_after_observation_is_stale() {
        let fixture = WindowsTxFixture::new();
        let git = |args: &[&str]| {
            let output = std::process::Command::new("git")
                .args(args)
                .current_dir(&fixture.repo)
                .env("GIT_AUTHOR_NAME", "acceptance")
                .env("GIT_AUTHOR_EMAIL", "acceptance@example.invalid")
                .env("GIT_COMMITTER_NAME", "acceptance")
                .env("GIT_COMMITTER_EMAIL", "acceptance@example.invalid")
                .output()
                .unwrap();
            assert!(output.status.success(), "git {args:?} failed");
        };
        git(&["init", "-q"]);
        git(&["config", "core.autocrlf", "false"]);
        git(&["config", "core.eol", "lf"]);
        std::fs::write(fixture.target("tracked.txt"), "committed\n").unwrap();
        git(&["add", "tracked.txt"]);
        git(&["commit", "-qm", "seed", "--no-gpg-sign"]);
        std::fs::write(fixture.target("tracked.txt"), "observed\n").unwrap();
        git(&["checkout", "--", "tracked.txt"]);
        let result = fixture
            .replace("tracked.txt", "observed\n", "replacement\n")
            .unwrap();
        assert!(
            result.is_none(),
            "a git checkout between observation and commit makes the write stale"
        );
        assert_eq!(
            std::fs::read_to_string(fixture.target("tracked.txt")).unwrap(),
            "committed\n",
            "the checkout content is preserved"
        );

        // At the commit boundary the held handle refuses the git rename too.
        std::fs::write(fixture.target("tracked.txt"), "observed\n").unwrap();
        let checkout = std::sync::Arc::new(std::sync::Mutex::new(None));
        let flag = checkout.clone();
        let repo = fixture.repo.clone();
        arm_windows_point_action(WindowsCommitPoint::CommitBoundary, move || {
            let output = std::process::Command::new("git")
                .args(["checkout", "--", "tracked.txt"])
                .current_dir(&repo)
                .output()
                .unwrap();
            *flag.lock().unwrap() = Some(output.status.success());
        });
        let result = fixture
            .replace("tracked.txt", "observed\n", "replacement\n")
            .unwrap();
        assert!(result.is_some());
        assert_eq!(
            *checkout.lock().unwrap(),
            Some(false),
            "git checkout cannot replace the locked entry"
        );
        assert_eq!(
            std::fs::read_to_string(fixture.target("tracked.txt")).unwrap(),
            "replacement\n"
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_replace_refuses_a_reparse_target() {
        let fixture = WindowsTxFixture::new();
        let real = fixture.target("real.txt");
        let link = fixture.target("link.txt");
        std::fs::write(&real, "approved\n").unwrap();
        match std::os::windows::fs::symlink_file(&real, &link) {
            Ok(()) => {
                let result = fixture.replace("link.txt", "approved\n", "replacement\n");
                assert!(
                    result.is_err(),
                    "a symlink target must be refused, not replaced: {result:?}"
                );
                assert_eq!(std::fs::read_to_string(&real).unwrap(), "approved\n");
                assert_eq!(std::fs::read_to_string(&link).unwrap(), "approved\n");
                assert!(!fixture.journal("link.txt").exists());
                let _ = std::fs::remove_file(&link);
            }
            Err(error) => {
                eprintln!(
                    "skip symlink target setup: this account cannot create a file symlink ({error})"
                );
            }
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_replace_external_creation_in_publish_window_is_preserved_as_conflict() {
        let fixture = WindowsTxFixture::new();
        let target = fixture.target("file.txt");
        std::fs::write(&target, "approved\n").unwrap();
        let raced = target.clone();
        arm_windows_point_action(WindowsCommitPoint::MovedAside, move || {
            std::fs::write(&raced, "intruder\n").unwrap();
        });
        let result = fixture.replace("file.txt", "approved\n", "replacement\n");
        assert!(
            result.is_err(),
            "publishing over a file created in the window must fail: {result:?}"
        );
        assert_eq!(
            std::fs::read_to_string(&target).unwrap(),
            "intruder\n",
            "the external creation is preserved"
        );
        let journal_path = fixture.journal("file.txt");
        assert!(journal_path.exists(), "the conflict record is kept");
        let body: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&journal_path).unwrap()).unwrap();
        let backup_name = body["backup_name"].as_str().unwrap().to_string();
        let backup = fixture.repo.join(&backup_name);
        assert_eq!(
            std::fs::read_to_string(&backup).unwrap(),
            "approved\n",
            "the approved original is preserved at the recorded backup name"
        );
        let recovered = fixture.recover();
        assert_eq!(recovered.unresolved, 1, "{recovered:?}");
        assert!(!recovered.failures.is_empty());
        assert!(
            journal_path.exists(),
            "an unresolved record stays for the user"
        );
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "intruder\n");
        assert_eq!(std::fs::read_to_string(&backup).unwrap(), "approved\n");
    }

    #[cfg(windows)]
    #[test]
    fn windows_replace_crash_before_move_aside_rolls_back_cleanly() {
        for point in [
            WindowsCommitPoint::JournalPrepared,
            WindowsCommitPoint::StagedCreated,
            WindowsCommitPoint::StagedWritten,
            WindowsCommitPoint::BeforeMoveAside,
        ] {
            let fixture = WindowsTxFixture::new();
            let target = fixture.target("file.txt");
            std::fs::write(&target, "approved\n").unwrap();
            let journal = fixture.journal("file.txt");
            crash_windows_operation(
                &fixture,
                "file.txt",
                "replace",
                "",
                "approved\n",
                "replacement\n",
                point,
                false,
            );
            assert!(journal.exists(), "{point:?}: the durable record must exist");
            assert_eq!(
                std::fs::read_to_string(&target).unwrap(),
                "approved\n",
                "{point:?}: the target must be unchanged"
            );
            let recovered = fixture.recover();
            assert_eq!(recovered.recovered, 1, "{point:?}: {recovered:?}");
            assert_eq!(recovered.unresolved, 0, "{point:?}: {recovered:?}");
            assert!(recovered.failures.is_empty(), "{point:?}: {recovered:?}");
            assert!(!journal.exists(), "{point:?}: the record is resolved");
            assert_eq!(std::fs::read_to_string(&target).unwrap(), "approved\n");
            assert!(
                fixture.stray_siblings().is_empty(),
                "{point:?}: {:?}",
                fixture.stray_siblings()
            );
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_replace_crash_after_move_aside_restores_the_original() {
        let fixture = WindowsTxFixture::new();
        let target = fixture.target("file.txt");
        std::fs::write(&target, "approved\n").unwrap();
        let journal = fixture.journal("file.txt");
        crash_windows_operation(
            &fixture,
            "file.txt",
            "replace",
            "",
            "approved\n",
            "replacement\n",
            WindowsCommitPoint::MovedAside,
            false,
        );
        assert!(!target.exists(), "the target name is temporarily vacant");
        assert!(!fixture.stray_siblings().is_empty());
        let recovered = fixture.recover();
        assert_eq!(recovered.rolled_back, 1, "{recovered:?}");
        assert_eq!(recovered.unresolved, 0, "{recovered:?}");
        assert!(!journal.exists());
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "approved\n");
        assert!(fixture.stray_siblings().is_empty());

        let second = fixture.recover();
        assert_eq!(second.recovered, 0, "repeated recovery is idempotent");
    }

    #[cfg(windows)]
    #[test]
    fn windows_replace_crash_after_publish_commits_or_stays_unresolved_without_backup() {
        // Crash after publish, with the displaced original present: both
        // objects prove the commit, so recovery commits and cleans the backup.
        {
            let fixture = WindowsTxFixture::new();
            let target = fixture.target("file.txt");
            std::fs::write(&target, "approved\n").unwrap();
            let journal = fixture.journal("file.txt");
            crash_windows_operation(
                &fixture,
                "file.txt",
                "replace",
                "",
                "approved\n",
                "replacement\n",
                WindowsCommitPoint::Published,
                false,
            );
            assert_eq!(std::fs::read_to_string(&target).unwrap(), "replacement\n");
            assert!(journal.exists());
            let recovered = fixture.recover();
            assert_eq!(recovered.committed, 1, "{recovered:?}");
            assert_eq!(recovered.unresolved, 0, "{recovered:?}");
            assert!(!journal.exists());
            assert_eq!(std::fs::read_to_string(&target).unwrap(), "replacement\n");
            assert!(fixture.stray_siblings().is_empty());
        }
        // Crash after the Verified decision: cleanup completes even when the
        // backup has already vanished (R-06 durable decision).
        {
            let fixture = WindowsTxFixture::new();
            let target = fixture.target("file.txt");
            std::fs::write(&target, "approved\n").unwrap();
            let journal = fixture.journal("file.txt");
            crash_windows_operation(
                &fixture,
                "file.txt",
                "replace",
                "",
                "approved\n",
                "replacement\n",
                WindowsCommitPoint::VerifiedJournal,
                false,
            );
            let body: serde_json::Value =
                serde_json::from_slice(&std::fs::read(&journal).unwrap()).unwrap();
            let backup = fixture.repo.join(body["backup_name"].as_str().unwrap());
            std::fs::remove_file(&backup).unwrap();
            let recovered = fixture.recover();
            assert_eq!(recovered.committed, 1, "{recovered:?}");
            assert_eq!(recovered.unresolved, 0, "{recovered:?}");
            assert!(!journal.exists());
            assert_eq!(std::fs::read_to_string(&target).unwrap(), "replacement\n");
        }
        // Crash after publish before the Verified decision, backup missing:
        // content alone must not be counted as a verified commit.
        {
            let fixture = WindowsTxFixture::new();
            let target = fixture.target("file.txt");
            std::fs::write(&target, "approved\n").unwrap();
            let journal = fixture.journal("file.txt");
            crash_windows_operation(
                &fixture,
                "file.txt",
                "replace",
                "",
                "approved\n",
                "replacement\n",
                WindowsCommitPoint::Published,
                false,
            );
            let body: serde_json::Value =
                serde_json::from_slice(&std::fs::read(&journal).unwrap()).unwrap();
            let backup = fixture.repo.join(body["backup_name"].as_str().unwrap());
            std::fs::remove_file(&backup).unwrap();
            let recovered = fixture.recover();
            assert_eq!(recovered.committed, 0, "{recovered:?}");
            assert_eq!(recovered.unresolved, 1, "{recovered:?}");
            assert!(journal.exists(), "an unverified record is kept");
            assert_eq!(std::fs::read_to_string(&target).unwrap(), "replacement\n");
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_replace_crash_conflicts_preserve_user_content_and_evidence() {
        // External file created at the vacant target while moved aside.
        {
            let fixture = WindowsTxFixture::new();
            let target = fixture.target("file.txt");
            std::fs::write(&target, "approved\n").unwrap();
            let journal = fixture.journal("file.txt");
            crash_windows_operation(
                &fixture,
                "file.txt",
                "replace",
                "",
                "approved\n",
                "replacement\n",
                WindowsCommitPoint::MovedAside,
                false,
            );
            std::fs::write(&target, "user-new\n").unwrap();
            let body: serde_json::Value =
                serde_json::from_slice(&std::fs::read(&journal).unwrap()).unwrap();
            let backup = fixture.repo.join(body["backup_name"].as_str().unwrap());
            let recovered = fixture.recover();
            assert_eq!(recovered.unresolved, 1, "{recovered:?}");
            assert!(journal.exists());
            assert_eq!(std::fs::read_to_string(&target).unwrap(), "user-new\n");
            assert_eq!(std::fs::read_to_string(&backup).unwrap(), "approved\n");
        }
        // External modification after publish before recovery.
        {
            let fixture = WindowsTxFixture::new();
            let target = fixture.target("file.txt");
            std::fs::write(&target, "approved\n").unwrap();
            let journal = fixture.journal("file.txt");
            crash_windows_operation(
                &fixture,
                "file.txt",
                "replace",
                "",
                "approved\n",
                "replacement\n",
                WindowsCommitPoint::Published,
                false,
            );
            std::fs::write(&target, "post-crash-edit\n").unwrap();
            let recovered = fixture.recover();
            assert_eq!(recovered.unresolved, 1, "{recovered:?}");
            assert!(journal.exists());
            assert_eq!(
                std::fs::read_to_string(&target).unwrap(),
                "post-crash-edit\n"
            );
        }
        // Displaced backup missing and target missing: never claim a rollback
        // or commit; the record stays.
        {
            let fixture = WindowsTxFixture::new();
            let target = fixture.target("file.txt");
            std::fs::write(&target, "approved\n").unwrap();
            let journal = fixture.journal("file.txt");
            crash_windows_operation(
                &fixture,
                "file.txt",
                "replace",
                "",
                "approved\n",
                "replacement\n",
                WindowsCommitPoint::MovedAside,
                false,
            );
            let body: serde_json::Value =
                serde_json::from_slice(&std::fs::read(&journal).unwrap()).unwrap();
            let backup = fixture.repo.join(body["backup_name"].as_str().unwrap());
            std::fs::remove_file(&backup).unwrap();
            let recovered = fixture.recover();
            assert_eq!(recovered.unresolved, 1, "{recovered:?}");
            assert!(journal.exists());
            assert!(!target.exists());
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_replace_journal_verified_failure_is_recovered_as_committed() {
        let fixture = WindowsTxFixture::new();
        let target = fixture.target("file.txt");
        std::fs::write(&target, "approved\n").unwrap();
        let journal = fixture.journal("file.txt");
        arm_windows_journal_failure("verified");
        let result = fixture.replace("file.txt", "approved\n", "replacement\n");
        assert!(
            result.is_err(),
            "the commit must report the failed decision write: {result:?}"
        );
        assert_eq!(
            std::fs::read_to_string(&target).unwrap(),
            "replacement\n",
            "the verified replacement was published before the journal failure"
        );
        assert!(journal.exists(), "the pending record is kept for recovery");
        assert!(
            !fixture.stray_siblings().is_empty(),
            "the backup is preserved"
        );
        let recovered = fixture.recover();
        assert_eq!(recovered.committed, 1, "{recovered:?}");
        assert_eq!(recovered.unresolved, 0, "{recovered:?}");
        assert!(!journal.exists());
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "replacement\n");
        assert!(fixture.stray_siblings().is_empty());
    }

    #[cfg(windows)]
    #[test]
    fn windows_replace_staging_failures_leave_no_partial_state() {
        for stage in ["write", "sync"] {
            let fixture = WindowsTxFixture::new();
            let target = fixture.target("file.txt");
            std::fs::write(&target, "approved\n").unwrap();
            let journal = fixture.journal("file.txt");
            arm_windows_staging_failure(stage);
            let error = fixture
                .replace("file.txt", "approved\n", "replacement\n")
                .expect_err("staging failure must fail the write");
            assert_eq!(error.raw_os_error(), Some(112), "{stage}: {error}");
            assert_eq!(std::fs::read_to_string(&target).unwrap(), "approved\n");
            assert!(!journal.exists(), "{stage}: journal cleaned");
            assert!(
                fixture.stray_siblings().is_empty(),
                "{stage}: {:?}",
                fixture.stray_siblings()
            );
            let recovered = fixture.recover();
            assert_eq!(recovered.recovered, 0, "{stage}: {recovered:?}");
        }
        for stage in ["prepared", "created", "staged"] {
            let fixture = WindowsTxFixture::new();
            let target = fixture.target("file.txt");
            std::fs::write(&target, "approved\n").unwrap();
            let journal = fixture.journal("file.txt");
            arm_windows_journal_failure(stage);
            let error = fixture
                .replace("file.txt", "approved\n", "replacement\n")
                .expect_err("journal failure must fail the write");
            assert_eq!(error.raw_os_error(), Some(112), "{stage}: {error}");
            assert_eq!(std::fs::read_to_string(&target).unwrap(), "approved\n");
            assert!(!journal.exists(), "{stage}: journal cleaned: {journal:?}");
            assert!(
                fixture.stray_siblings().is_empty(),
                "{stage}: {:?}",
                fixture.stray_siblings()
            );
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_secret_transactions_keep_plaintext_private_through_crash_recovery() {
        // Replace interrupted between move-aside and publish.
        {
            let fixture = WindowsTxFixture::new();
            let target = fixture.target(".env");
            std::fs::write(&target, "OLD=1\n").unwrap();
            let journal = fixture.journal(".env");
            crash_windows_operation(
                &fixture,
                ".env",
                "replace_secret",
                "",
                "OLD=1\n",
                "SECRET=rotated\n",
                WindowsCommitPoint::MovedAside,
                true,
            );
            assert!(journal.exists());
            let body: serde_json::Value =
                serde_json::from_slice(&std::fs::read(&journal).unwrap()).unwrap();
            let backup = fixture.repo.join(body["backup_name"].as_str().unwrap());
            let temp = fixture.repo.join(body["temp_name"].as_str().unwrap());
            assert!(
                leveler_win_confine::verify_private_state_file(&backup).is_ok(),
                "the displaced credential must stay owner-only"
            );
            assert!(
                leveler_win_confine::verify_private_state_file(&temp).is_ok(),
                "the staged credential must stay owner-only"
            );
            let recovered = fixture.recover();
            assert_eq!(recovered.rolled_back, 1, "{recovered:?}");
            assert_eq!(std::fs::read_to_string(&target).unwrap(), "OLD=1\n");
            assert!(leveler_win_confine::verify_private_state_file(&target).is_ok());
            assert!(!journal.exists());
            assert!(fixture.stray_siblings().is_empty());
        }
        // Replace interrupted after publish before Verified.
        {
            let fixture = WindowsTxFixture::new();
            let target = fixture.target(".env");
            std::fs::write(&target, "OLD=1\n").unwrap();
            let journal = fixture.journal(".env");
            crash_windows_operation(
                &fixture,
                ".env",
                "replace_secret",
                "",
                "OLD=1\n",
                "SECRET=rotated\n",
                WindowsCommitPoint::Published,
                true,
            );
            assert_eq!(
                std::fs::read_to_string(&target).unwrap(),
                "SECRET=rotated\n"
            );
            assert!(
                leveler_win_confine::verify_private_state_file(&target).is_ok(),
                "the published credential must be owner-only"
            );
            assert!(journal.exists());
            let recovered = fixture.recover();
            assert_eq!(recovered.committed, 1, "{recovered:?}");
            assert_eq!(recovered.unresolved, 0, "{recovered:?}");
            assert!(!journal.exists());
            assert_eq!(
                std::fs::read_to_string(&target).unwrap(),
                "SECRET=rotated\n"
            );
            assert!(leveler_win_confine::verify_private_state_file(&target).is_ok());
            assert!(fixture.stray_siblings().is_empty());
        }
        // Credential creation interrupted after staging and after publish.
        {
            let fixture = WindowsTxFixture::new();
            let target = fixture.target(".env.new");
            let journal = fixture.journal(".env.new");
            crash_windows_operation(
                &fixture,
                ".env.new",
                "create_secret",
                "TOKEN=first\n",
                "",
                "",
                WindowsCommitPoint::StagedWritten,
                true,
            );
            assert!(!target.exists());
            assert!(journal.exists());
            let body: serde_json::Value =
                serde_json::from_slice(&std::fs::read(&journal).unwrap()).unwrap();
            let temp = fixture.repo.join(body["temp_name"].as_str().unwrap());
            assert!(
                leveler_win_confine::verify_private_state_file(&temp).is_ok(),
                "the staged credential must stay owner-only"
            );
            let recovered = fixture.recover();
            assert_eq!(recovered.recovered, 1, "{recovered:?}");
            assert_eq!(recovered.committed, 0, "{recovered:?}");
            assert!(!target.exists());
            assert!(!journal.exists());
            assert!(fixture.stray_siblings().is_empty());

            let fixture = WindowsTxFixture::new();
            let target = fixture.target(".env.new");
            let journal = fixture.journal(".env.new");
            crash_windows_operation(
                &fixture,
                ".env.new",
                "create_secret",
                "TOKEN=first\n",
                "",
                "",
                WindowsCommitPoint::Published,
                true,
            );
            assert_eq!(std::fs::read_to_string(&target).unwrap(), "TOKEN=first\n");
            assert!(leveler_win_confine::verify_private_state_file(&target).is_ok());
            let recovered = fixture.recover();
            assert_eq!(recovered.committed, 1, "{recovered:?}");
            assert!(!journal.exists());
            assert_eq!(std::fs::read_to_string(&target).unwrap(), "TOKEN=first\n");
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_create_is_no_overwrite_and_recovers_crashes() {
        let fixture = WindowsTxFixture::new();
        let target = fixture.target("new.txt");
        assert!(fixture.create("new.txt", "created\n", false).unwrap());
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "created\n");
        assert!(!fixture.create("new.txt", "again\n", false).unwrap());
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "created\n");
        assert!(!fixture.journal("new.txt").exists());

        // A file created in the publish window wins; our staged file is
        // discarded without touching it.
        let raced_fixture = WindowsTxFixture::new();
        let raced_target = raced_fixture.target("race.txt");
        let raced = raced_target.clone();
        arm_windows_point_action(WindowsCommitPoint::BeforeMoveAside, move || {
            std::fs::write(&raced, "intruder\n").unwrap();
        });
        assert!(
            !raced_fixture.create("race.txt", "ours\n", false).unwrap(),
            "a concurrent creator must make the create stale"
        );
        assert_eq!(
            std::fs::read_to_string(&raced_target).unwrap(),
            "intruder\n"
        );
        assert!(!raced_fixture.journal("race.txt").exists());
        assert!(raced_fixture.stray_siblings().is_empty());

        for point in [
            WindowsCommitPoint::JournalPrepared,
            WindowsCommitPoint::StagedCreated,
            WindowsCommitPoint::StagedWritten,
            WindowsCommitPoint::BeforeMoveAside,
        ] {
            let fixture = WindowsTxFixture::new();
            let target = fixture.target("new.txt");
            let journal = fixture.journal("new.txt");
            crash_windows_operation(
                &fixture,
                "new.txt",
                "create",
                "created\n",
                "",
                "",
                point,
                false,
            );
            assert!(!target.exists(), "{point:?}");
            let recovered = fixture.recover();
            assert_eq!(recovered.recovered, 1, "{point:?}: {recovered:?}");
            assert_eq!(recovered.committed, 0, "{point:?}: {recovered:?}");
            assert!(!target.exists(), "{point:?}");
            assert!(!journal.exists(), "{point:?}");
            assert!(fixture.stray_siblings().is_empty(), "{point:?}");
        }
        for point in [
            WindowsCommitPoint::Published,
            WindowsCommitPoint::VerifiedJournal,
        ] {
            let fixture = WindowsTxFixture::new();
            let target = fixture.target("new.txt");
            let journal = fixture.journal("new.txt");
            crash_windows_operation(
                &fixture,
                "new.txt",
                "create",
                "created\n",
                "",
                "",
                point,
                false,
            );
            assert_eq!(std::fs::read_to_string(&target).unwrap(), "created\n");
            let recovered = fixture.recover();
            assert_eq!(recovered.committed, 1, "{point:?}: {recovered:?}");
            assert!(!journal.exists(), "{point:?}");
            assert_eq!(std::fs::read_to_string(&target).unwrap(), "created\n");
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_concurrent_recovery_is_serialized_and_idempotent() {
        let fixture = WindowsTxFixture::new();
        let target = fixture.target("file.txt");
        std::fs::write(&target, "approved\n").unwrap();
        let journal = fixture.journal("file.txt");
        crash_windows_operation(
            &fixture,
            "file.txt",
            "replace",
            "",
            "approved\n",
            "replacement\n",
            WindowsCommitPoint::MovedAside,
            false,
        );
        let lock_path = journal.with_extension("lock");
        let held = TargetLock::acquire(lock_path.clone()).unwrap();
        let result_a = fixture._temp.path().join("recovery-a.json");
        let result_b = fixture._temp.path().join("recovery-b.json");
        let ready_a = fixture._temp.path().join("ready-a");
        let ready_b = fixture._temp.path().join("ready-b");
        let base = serde_json::json!({
            "action": "recover",
            "repo": fixture.repo.to_string_lossy(),
            "home": fixture.home.to_string_lossy(),
            "temp_dir": fixture._temp.path().to_string_lossy(),
        });
        let mut cfg_a = base.clone();
        cfg_a["result_file"] = serde_json::json!(result_a.to_string_lossy());
        cfg_a["ready_file"] = serde_json::json!(ready_a.to_string_lossy());
        let mut cfg_b = base.clone();
        cfg_b["result_file"] = serde_json::json!(result_b.to_string_lossy());
        cfg_b["ready_file"] = serde_json::json!(ready_b.to_string_lossy());
        let exe = std::env::current_exe().unwrap();
        let mut child_a = std::process::Command::new(&exe)
            .args([
                "--exact",
                "workspace::editor::tests::windows_tx_child_helper",
                "--ignored",
                "--nocapture",
            ])
            .env(
                "LEVELER_WINDOWS_TX_CHILD",
                serde_json::to_string(&cfg_a).unwrap(),
            )
            .stdin(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let mut child_b = std::process::Command::new(&exe)
            .args([
                "--exact",
                "workspace::editor::tests::windows_tx_child_helper",
                "--ignored",
                "--nocapture",
            ])
            .env(
                "LEVELER_WINDOWS_TX_CHILD",
                serde_json::to_string(&cfg_b).unwrap(),
            )
            .stdin(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let started = std::time::Instant::now();
        while !(ready_a.exists() && ready_b.exists()) {
            assert!(
                started.elapsed() < std::time::Duration::from_secs(20),
                "recovery children did not start"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        drop(held);
        assert!(child_a.wait().unwrap().success());
        assert!(child_b.wait().unwrap().success());
        let summary_a: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&result_a).unwrap()).unwrap();
        let summary_b: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&result_b).unwrap()).unwrap();
        let rolled_back =
            summary_a["rolled_back"].as_u64().unwrap() + summary_b["rolled_back"].as_u64().unwrap();
        let committed =
            summary_a["committed"].as_u64().unwrap() + summary_b["committed"].as_u64().unwrap();
        let unresolved =
            summary_a["unresolved"].as_u64().unwrap() + summary_b["unresolved"].as_u64().unwrap();
        assert_eq!(
            rolled_back, 1,
            "exactly one recovery restores: {summary_a} {summary_b}"
        );
        assert_eq!(committed, 0);
        assert_eq!(unresolved, 0);
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "approved\n");
        assert!(!journal.exists());
        assert!(fixture.stray_siblings().is_empty());
    }

    #[cfg(windows)]
    #[test]
    fn windows_two_concurrent_writers_leave_one_complete_version() {
        let fixture = WindowsTxFixture::new();
        let target = fixture.target("shared.txt");
        std::fs::write(&target, "base\n").unwrap();
        let exe = std::env::current_exe().unwrap();
        let make_child = |replacement: &str, name: &str| {
            let result_file = fixture._temp.path().join(format!("writer-{name}.txt"));
            let config = serde_json::json!({
                "action": "replace_locked",
                "repo": fixture.repo.to_string_lossy(),
                "home": fixture.home.to_string_lossy(),
                "temp_dir": fixture._temp.path().to_string_lossy(),
                "relative": "shared.txt",
                "expected": "base\n",
                "replacement": replacement,
                "result_file": result_file.to_string_lossy(),
            });
            (
                std::process::Command::new(&exe)
                    .args([
                        "--exact",
                        "workspace::editor::tests::windows_tx_child_helper",
                        "--ignored",
                        "--nocapture",
                    ])
                    .env(
                        "LEVELER_WINDOWS_TX_CHILD",
                        serde_json::to_string(&config).unwrap(),
                    )
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .spawn()
                    .unwrap(),
                result_file,
            )
        };
        let (mut first, first_result) = make_child("first\n", "a");
        let (mut second, second_result) = make_child("second\n", "b");
        assert!(first.wait().unwrap().success());
        assert!(second.wait().unwrap().success());
        let first_outcome = std::fs::read_to_string(&first_result).unwrap();
        let second_outcome = std::fs::read_to_string(&second_result).unwrap();
        let outcomes = [first_outcome.as_str(), second_outcome.as_str()];
        assert_eq!(
            outcomes
                .iter()
                .filter(|outcome| **outcome == "written")
                .count(),
            1,
            "exactly one writer wins: {outcomes:?}"
        );
        assert_eq!(
            outcomes
                .iter()
                .filter(|outcome| **outcome == "stale")
                .count(),
            1,
            "the other writer observes stale content: {outcomes:?}"
        );
        let final_content = std::fs::read_to_string(&target).unwrap();
        let expected_winner = if first_outcome == "written" {
            "first\n"
        } else {
            "second\n"
        };
        assert_eq!(final_content, expected_winner);
        assert!(!fixture.journal("shared.txt").exists());
        assert!(fixture.stray_siblings().is_empty());
    }
}
