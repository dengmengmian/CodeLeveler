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
    capability: leveler_core::Capability,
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
    capability: leveler_core::Capability,
) -> Option<leveler_core::ResourceIdentity> {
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
                leveler_core::ResourceIdentity::FilesystemPath { canonical_path, .. }
                    if std::path::Path::new(canonical_path) == resolved =>
                {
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
        let workspace =
            editing_workspace(context, resolved, leveler_core::Capability::FilesystemWrite)?;
        let lock_path =
            leveler_project::layout::target_lock_path(&context.execution.environment, resolved);
        #[cfg(unix)]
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
                leveler_core::Capability::FilesystemWrite,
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
                leveler_core::Capability::FilesystemWrite,
            );
            let target = resolved.to_path_buf();
            let private = secret;
            committed_permissions = tokio::task::spawn_blocking(
                move || -> std::io::Result<Option<std::fs::Permissions>> {
                    let commit = open_windows_replace_context(&root_dir, &relative)?;
                    if private {
                        windows_capability_replace_secret(
                            commit,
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
        let workspace =
            editing_workspace(context, resolved, leveler_core::Capability::FilesystemWrite)?;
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
                leveler_core::Capability::FilesystemWrite,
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
            if secret {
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
                    leveler_core::Capability::FilesystemWrite,
                );
                tokio::task::spawn_blocking(
                    move || -> std::io::Result<(bool, Option<std::fs::Metadata>)> {
                        let commit = open_windows_replace_context(&root_dir, &relative)?;
                        let created = windows_capability_create_secret(
                            commit,
                            &target,
                            &content,
                            resource
                                .as_ref()
                                .map(|resource| (target.as_path(), resource)),
                        )?;
                        let metadata = created.then(|| std::fs::metadata(&target)).transpose()?;
                        Ok((created, metadata))
                    },
                )
                .await
                .map_err(|e| ToolError::Io(format!("join private credential create: {e}")))?
                .map_err(|e| ToolError::Io(format!("private credential create: {e}")))
            } else {
                create_plain_file(resolved, content, permissions).await
            }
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
///
/// On Windows a hard link gives the create no-overwrite semantics without the
/// access policy a credential file needs; credential creates take the private
/// staged-file path instead.
#[cfg(not(unix))]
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
    })
}

/// Open the target with write sharing denied. A writer that already holds
/// write access makes this fail with a sharing violation; a writer that
/// arrives later cannot open the entry until the commit finishes. Delete
/// sharing stays enabled because our own rename must replace the entry.
#[cfg(windows)]
fn open_windows_target(context: &WindowsReplaceContext) -> std::io::Result<cap_std::fs::File> {
    use cap_std::fs::OpenOptionsExt as _;
    const FILE_SHARE_READ: u32 = 0x0000_0001;
    const FILE_SHARE_DELETE: u32 = 0x0000_0004;
    let mut options = cap_std::fs::OpenOptions::new();
    options
        .read(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_DELETE);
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

/// Replace a file using only a stable Windows parent-directory capability.
///
/// `cap-std` resolves every component from the held directory handle and keeps
/// Windows directory handles open without `FILE_SHARE_DELETE`. Therefore a
/// concurrent junction/symlink swap cannot redirect the final read, temporary
/// creation, or rename outside the workspace. `cap-tempfile` supplies an
/// unguessable create-new name and cleans it up on every error path.
#[cfg(windows)]
fn windows_capability_replace(
    context: WindowsReplaceContext,
    expected: &str,
    replacement: &str,
    authorization: Option<(&std::path::Path, &leveler_core::ResourceIdentity)>,
) -> std::io::Result<Option<std::fs::Permissions>> {
    use std::io::{Read, Write};

    let Some(mut target) = open_windows_target_or_stale(&context)? else {
        return Ok(None);
    };
    // The object the path currently names must be the object the grant froze.
    // Taking the identity from the opened handle closes the window between the
    // path-based revalidation and this open.
    verify_windows_resource_identity(&target, authorization)?;
    // Keep cap-std permissions for the temp write path (TempFile::as_file uses
    // cap_std::fs::Permissions). Map only the readonly bit to std for the
    // checkpoint return type used by the rest of the crate.
    let cap_permissions = target.metadata()?.permissions();
    let std_permissions = windows_std_permissions_matching(cap_permissions.readonly())?;
    let mut current = String::new();
    target.read_to_string(&mut current)?;
    if current != expected {
        return Ok(None);
    }
    drop(target);

    let mut temp = cap_tempfile::TempFile::new(&context.parent)?;
    temp.write_all(replacement.as_bytes())?;
    temp.flush()?;
    temp.as_file().set_permissions(cap_permissions)?;
    temp.as_file().sync_all()?;

    // Re-read at the commit boundary. The handle denies write sharing, so a
    // non-cooperating writer cannot change the object between this read and
    // the rename; a writer that already held write access made the open fail
    // above and the call reports staleness. The fresh handle is checked
    // against the frozen identity again so a replaced entry is refused even
    // when its bytes happen to match.
    let Some(mut verification) = open_windows_target_or_stale(&context)? else {
        return Ok(None);
    };
    verify_windows_resource_identity(&verification, authorization)?;
    let mut current = String::new();
    verification.read_to_string(&mut current)?;
    if current != expected {
        return Ok(None);
    }
    run_windows_commit_barrier();
    temp.replace(&context.target_name)?;
    drop(verification);
    Ok(Some(std_permissions))
}

/// A staged credential file that is removed on every path that does not
/// commit it. The file is created with the private DACL, so an unclean exit
/// still leaves only a privately protected, unguessably named file behind.
#[cfg(windows)]
struct StagedPrivateFile {
    path: std::path::PathBuf,
    keep: bool,
}

#[cfg(windows)]
impl StagedPrivateFile {
    /// Create the private staged file and write `content` through the same
    /// handle. The plaintext never exists under a broader DACL and is never
    /// reopened by path before the commit.
    fn create(target: &std::path::Path, content: &str) -> std::io::Result<Self> {
        use std::io::Write;
        let parent = target.parent().unwrap_or_else(|| std::path::Path::new("."));
        let path = parent.join(unique_temp_name(target));
        // The security descriptor is part of CreateFileW: the file never
        // exists with an inherited, broader DACL.
        let mut file = leveler_win_confine::create_private_file(&path)?;
        file.write_all(content.as_bytes())?;
        file.flush()?;
        file.sync_all()?;
        drop(file);
        Ok(Self { path, keep: false })
    }

    fn path(&self) -> &std::path::Path {
        &self.path
    }
}

#[cfg(windows)]
impl Drop for StagedPrivateFile {
    fn drop(&mut self) {
        if !self.keep {
            let _ = std::fs::remove_file(&self.path);
        }
    }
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

/// Create a credential file atomically from a staged file that is private from
/// creation. No existing target may be overwritten; an object that appeared
/// concurrently reports `Ok(false)` so the editor returns `Stale`.
#[cfg(windows)]
fn windows_capability_create_secret(
    context: WindowsReplaceContext,
    target_path: &std::path::Path,
    content: &str,
    authorization: Option<(&std::path::Path, &leveler_core::ResourceIdentity)>,
) -> std::io::Result<bool> {
    match context.parent.open(&context.target_name) {
        Ok(_) => return Ok(false),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let _ = authorization; // A new object has no prior identity to bind.
    let mut staged = StagedPrivateFile::create(target_path, content)?;
    match leveler_win_confine::move_private_file(staged.path(), target_path, false) {
        Ok(()) => {
            staged.keep = true;
            ensure_private_credential_file(target_path)?;
            Ok(true)
        }
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Ok(false),
        Err(error) => Err(error),
    }
}

/// Replace a credential file using a staged file whose owner-only DACL is
/// applied when it is created.
///
/// The order matters and was measured on Windows 11:
/// * `MoveFileExW` keeps the *source* file's DACL, so the committed target is
///   private because the staged file always was.
/// * `ReplaceFileW` keeps the *replaced* file's DACL, so it must not be used.
///
/// An existing target is tightened before the rename. If the target already
/// holds a credential under a broad ACL, that value stops being readable by
/// other principals before the new value becomes visible. A failure to
/// tighten therefore fails the write.
#[cfg(windows)]
fn windows_capability_replace_secret(
    context: WindowsReplaceContext,
    target_path: &std::path::Path,
    expected: &str,
    replacement: &str,
    authorization: Option<(&std::path::Path, &leveler_core::ResourceIdentity)>,
) -> std::io::Result<Option<std::fs::Permissions>> {
    use std::io::Read;

    let existing_permissions = match context.parent.open(&context.target_name) {
        Ok(mut target) => {
            verify_windows_resource_identity(&target, authorization)?;
            let cap_permissions = target.metadata()?.permissions();
            let std_permissions = windows_std_permissions_matching(cap_permissions.readonly())?;
            let mut current = String::new();
            target.read_to_string(&mut current)?;
            if current != expected {
                return Ok(None);
            }
            Some(std_permissions)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(error),
    };
    if existing_permissions.is_some() {
        // Fail closed: the destination may already contain a credential.
        leveler_win_confine::secure_private_file(target_path)?;
    }

    let mut staged = StagedPrivateFile::create(target_path, replacement)?;

    // Re-read at the commit boundary. The handle denies write sharing, so the
    // staged plaintext cannot be published over a concurrent writer; the
    // handle stays open through the rename.
    let verification = match open_windows_target_or_stale(&context) {
        Ok(Some(mut target)) => {
            verify_windows_resource_identity(&target, authorization)?;
            let mut current = String::new();
            target.read_to_string(&mut current)?;
            if current != expected {
                return Ok(None);
            }
            Some(target)
        }
        Ok(None) => return Ok(None),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };

    run_windows_commit_barrier();
    if existing_permissions.is_some() {
        // The target is open through the deny-write verification handle, so a
        // move cannot replace it; `ReplaceFileW` keeps the target's DACL,
        // which `secure_private_file` already tightened above.
        leveler_win_confine::replace_private_file(staged.path(), target_path)?;
    } else {
        leveler_win_confine::move_private_file(staged.path(), target_path, false)?;
    }
    drop(verification);
    staged.keep = true;
    ensure_private_credential_file(target_path)?;
    Ok(existing_permissions.or(Some(windows_std_permissions_matching(false)?)))
}

/// Compare the identity of an opened object with the frozen grant.
///
/// The identity is read from the handle, not from the path, so a rename or a
/// case-only spelling change does not break a legitimate grant and a
/// delete/recreate does not inherit one.
#[cfg(windows)]
fn verify_windows_resource_identity(
    file: &cap_std::fs::File,
    authorization: Option<(&std::path::Path, &leveler_core::ResourceIdentity)>,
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
    authorization: Option<(&std::path::Path, &leveler_core::ResourceIdentity)>,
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

/// Non-Unix replacement currently uses a platform-specific commit path and
/// has no exchange transaction record to recover.
#[cfg(not(unix))]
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

#[cfg(unix)]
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
    authorization: Option<(&std::path::Path, &leveler_core::ResourceIdentity)>,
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
    authorization: Option<(&std::path::Path, &leveler_core::ResourceIdentity)>,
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

        assert!(
            std::fs::rename(root.path().join("src"), root.path().join("src-old")).is_err(),
            "an open parent capability must deny the rename needed for a junction swap"
        );
        assert!(
            windows_capability_replace(context, "old\n", "new\n", None)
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
        let result = windows_capability_replace(context, "approved\n", "replacement\n", None);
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
        let result = windows_capability_replace(context, "approved\n", "replacement\n", None);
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
        let granted = workspace
            .clone()
            .with_resource_bindings(vec![leveler_core::GrantBinding {
                capability: leveler_core::Capability::FilesystemWrite,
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
}
