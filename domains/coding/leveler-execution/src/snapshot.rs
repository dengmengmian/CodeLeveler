//! Workspace snapshots for command-driven mutations (spec §19).
//!
//! Edits made by tools go through [`crate::Checkpoint`], but a subprocess can
//! create/modify/delete files the checkpoint never saw (`git reset --hard`, a
//! script deleting files). For git workspaces we capture the whole tree
//! (tracked + untracked, `.gitignore` respected) as a git tree object via a
//! temporary index — cheap, content-addressed, and it survives a process crash
//! because the object lives in `.git/objects`. Non-git workspaces cannot be
//! snapshotted; callers must say so instead of silently losing rollback.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::sync::atomic::{AtomicU64, Ordering};

/// Serializes every capture, because they share one persistent git index per
/// repository (see [`WorkspaceSnapshot::capture`]).
///
/// Captures used to be effectively serial: they happened inside a foreground
/// command, or at the end of a `wait_task` call. Background settlement now runs
/// when a task's process exits, which can be at any moment, so two captures can
/// overlap. Git takes an exclusive `.lock` on an index file, so the loser gets
/// "Unable to create '…snapshot.index.lock'" — and a settlement that cannot
/// diff cannot enforce the task's write scope. One global lock is enough:
/// a capture is short, and it is already the serialization point for the
/// commands it measures.
static CAPTURE: LazyLock<tokio::sync::Mutex<()>> = LazyLock::new(|| tokio::sync::Mutex::new(()));

/// A captured workspace state: a git tree object id.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SnapshotId(pub String);

impl std::fmt::Display for SnapshotId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// Errors from snapshot operations.
#[derive(Debug, thiserror::Error)]
pub enum SnapshotError {
    #[error("git failed: {0}")]
    Git(String),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}

/// Captures and restores git-workspace snapshots.
pub struct WorkspaceSnapshot;

impl WorkspaceSnapshot {
    /// Capture the working tree (tracked + untracked, ignoring `.gitignore`d
    /// files) as a tree object. Returns `Ok(None)` when `root` is not inside a
    /// git repository (or git is unavailable) — the caller must surface that
    /// the command's changes will not be recoverable.
    pub async fn capture(root: &Path) -> Result<Option<SnapshotId>, SnapshotError> {
        let Some(git_dir) = git_dir(root).await else {
            return Ok(None);
        };
        // Reuse a persistent per-repo index rather than a fresh temp one. A
        // fresh (empty) index forces `git add -A` to re-hash every tracked file
        // on every snapshot — O(repo size) per command (0.3s on a 5k-file repo,
        // and this runs twice per command). A persistent index carries git's
        // stat cache, so `git add -A` only re-hashes files that actually
        // changed (measured ~7-10x faster). run_command is serial, so a single
        // shared index is safe.
        let index = git_dir.join("leveler").join("snapshot.index");
        if let Some(parent) = index.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let _serialized = CAPTURE.lock().await;
        match capture_with_index(root, &index).await {
            Ok(sha) => Ok(Some(SnapshotId(sha.trim().to_string()))),
            Err(_) => {
                // The shared index is only an optimization. An external
                // `git gc`/`prune` can remove objects it still references, and
                // the index itself can be left unusable. Re-hash once with a
                // fresh index: a command's settlement must not be lost to a
                // stale cache, and the retry is bounded to this one capture.
                // The retry index lives under `.git/leveler/`, never in the
                // worktree, so staging it can never change the captured tree.
                let fresh = git_dir.join("leveler").join(format!(
                    "snapshot-retry-{}-{}.index",
                    std::process::id(),
                    TEMP_ORDINAL.fetch_add(1, Ordering::Relaxed)
                ));
                let result = capture_with_index(root, &fresh).await;
                let _ = std::fs::remove_file(&fresh);
                result.map(|sha| Some(SnapshotId(sha.trim().to_string())))
            }
        }
    }

    /// Whether this workspace can observe file changes at all.
    ///
    /// A git work tree can; a plain directory cannot. The distinction matters
    /// to a caller deciding whether a missing snapshot is an operational
    /// failure (change scope UNKNOWN) or a workspace with no observation
    /// capability (already reported to the model, no new fact).
    pub async fn tracks_changes(root: &Path) -> bool {
        git_dir(root).await.is_some()
    }

    /// Capture only the namespace this execution may mutate. The temporary
    /// index starts empty, so another owner's files never enter this snapshot.
    pub async fn capture_for_scope(
        root: &Path,
        scope: &crate::WriteScope,
    ) -> Result<Option<SnapshotId>, SnapshotError> {
        let crate::WriteScope::ScopedWorkspace {
            allowed, excluded, ..
        } = scope
        else {
            return if matches!(scope, crate::WriteScope::None) {
                Ok(None)
            } else {
                Self::capture(root).await
            };
        };
        let Some(git_dir) = git_dir(root).await else {
            return Ok(None);
        };
        let index = git_dir.join(temp_index_path().file_name().expect("index filename"));
        let result = async {
            git(root, &["read-tree", "--empty"], Some(&index)).await?;
            let mut paths = Vec::new();
            for path in allowed {
                let relative = path
                    .strip_prefix(root)
                    .map_err(|_| SnapshotError::Git("scope escapes workspace".into()))?;
                if relative
                    .components()
                    .any(|c| matches!(c, std::path::Component::ParentDir))
                {
                    return Err(SnapshotError::Git("scope contains parent traversal".into()));
                }
                if path.exists() {
                    paths.push(if relative.as_os_str().is_empty() {
                        ".".to_string()
                    } else {
                        format!(":(literal){}", relative.display())
                    });
                }
            }
            if !paths.is_empty() {
                for path in excluded {
                    let relative = path.strip_prefix(root).map_err(|_| {
                        SnapshotError::Git("scope exclusion escapes workspace".into())
                    })?;
                    paths.push(format!(":(exclude,literal){}", relative.display()));
                }
                let mut args = vec!["add", "-A", "--"];
                args.extend(paths.iter().map(String::as_str));
                git(root, &args, Some(&index)).await?;
            }
            Ok(Some(SnapshotId(
                git(root, &["write-tree"], Some(&index))
                    .await?
                    .trim()
                    .to_string(),
            )))
        }
        .await;
        let _ = std::fs::remove_file(&index);
        result
    }

    pub async fn changed_since_for_scope(
        root: &Path,
        id: &SnapshotId,
        scope: &crate::WriteScope,
    ) -> Result<Vec<String>, SnapshotError> {
        let Some(now) = Self::capture_for_scope(root, scope).await? else {
            return Err(SnapshotError::Git("workspace snapshot unavailable".into()));
        };
        Self::changed_between(root, id, &now).await
    }

    /// Restore the working tree to `id`: rewrite every file in the snapshot
    /// and delete files that did not exist in it. The repository's real index
    /// and HEAD are left untouched.
    pub async fn restore(root: &Path, id: &SnapshotId) -> Result<(), SnapshotError> {
        let index = temp_index_path();
        let result = async {
            let in_snapshot =
                git_paths(root, &["ls-tree", "-r", "-z", "--name-only", &id.0], None).await?;
            ensure_restore_scope(root, &in_snapshot).await?;
            git(root, &["read-tree", &id.0], Some(&index)).await?;
            git(root, &["checkout-index", "-a", "-f"], Some(&index)).await?;

            // Checkout can restore an earlier set of ignore rules.
            ensure_restore_scope(root, &in_snapshot).await?;
            // Delete files that exist now but were not in the snapshot. The
            // current set comes from tracked + untracked (ignored files are
            // left alone, same as capture).
            let current = git_paths(
                root,
                &[
                    "ls-files",
                    "-z",
                    "--cached",
                    "--others",
                    "--exclude-standard",
                ],
                None,
            )
            .await?;
            // A deletion failure must surface: a file the snapshot says should
            // not exist but survives the restore leaves the workspace out of
            // sync with the transcript the caller reports as rolled back.
            let mut failed: Vec<String> = Vec::new();
            for path in current.difference(&in_snapshot) {
                match std::fs::remove_file(root.join(path)) {
                    Ok(()) => {}
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    Err(e) => failed.push(format!("{}: {e}", path.display())),
                }
            }
            if !failed.is_empty() {
                return Err(SnapshotError::Git(format!(
                    "restore incomplete; could not delete: {}",
                    failed.join(", ")
                )));
            }
            Ok(())
        }
        .await;
        let _ = std::fs::remove_file(&index);
        result
    }

    /// The commit HEAD points at, or `None` when `root` is not a git
    /// repository (or has no commit yet, or git is unavailable).
    ///
    /// A command changes the working tree two ways that a tree diff cannot
    /// tell apart: by writing files, or by moving HEAD (`pull`, `switch`,
    /// `reset`). Only the first is something the run authored, so the position
    /// has to be observable on both sides of a command.
    pub async fn head_commit(root: &Path) -> Option<String> {
        git_dir(root).await?;
        let head = git(root, &["rev-parse", "HEAD"], None).await.ok()?;
        Some(head.trim().to_string())
    }

    /// Whether the HEAD moves recorded since `before` include one that CREATED
    /// a commit.
    ///
    /// Tree state cannot tell content that arrived from the object store
    /// (`pull`, `switch`) from content a command wrote and then committed:
    /// both end with the working tree matching HEAD exactly. Git's own reflog
    /// can, because it records what each move WAS. Anything it cannot answer
    /// reads as `true`, so an unreadable or too-short reflog keeps every path
    /// attributed to the command that ran.
    pub async fn head_moves_since_include_a_commit(root: &Path, before: &str) -> bool {
        const WINDOW: &str = "-50";
        let Ok(out) = git(
            root,
            &["reflog", "show", "HEAD", "--format=%H %gs", WINDOW],
            None,
        )
        .await
        else {
            return true;
        };
        for line in out.lines() {
            let (sha, subject) = line.split_once(' ').unwrap_or((line, ""));
            // Walked back to where the command started: every move it made has
            // been seen, and none of them created a commit.
            if sha == before {
                return false;
            }
            // "commit", "commit (amend)", "commit (initial)", "commit (merge)".
            if subject.starts_with("commit") {
                return true;
            }
        }
        true
    }

    /// The paths whose current content a move of HEAD from `before` to `after`
    /// fully accounts for.
    ///
    /// A path qualifies only when the move changed it AND the working tree now
    /// holds exactly what `after` records. A path the move touched but that is
    /// still dirty was written by whoever ran the command, so it is deliberately
    /// left out: the caller must keep treating it as an authored change.
    pub async fn paths_explained_by_head_move(
        root: &Path,
        before: &str,
        after: &str,
    ) -> Result<Vec<String>, SnapshotError> {
        let moved = nul_paths(
            git(
                root,
                &["diff-tree", "-r", "-z", "--name-only", before, after],
                None,
            )
            .await?,
        );
        if moved.is_empty() {
            return Ok(Vec::new());
        }
        // Tracked paths differing from HEAD, plus paths git does not track at
        // all: together, everything the working tree holds that HEAD does not.
        let mut dirty = nul_paths(git(root, &["diff", "-z", "--name-only", "HEAD"], None).await?);
        dirty.extend(nul_paths(
            git(
                root,
                &["ls-files", "-z", "--others", "--exclude-standard"],
                None,
            )
            .await?,
        ));
        Ok(moved
            .into_iter()
            .filter(|path| !dirty.contains(path))
            .collect())
    }

    /// The paths that changed between `id` and the current working tree.
    pub async fn changed_since(root: &Path, id: &SnapshotId) -> Result<Vec<String>, SnapshotError> {
        let Some(now) = Self::capture(root).await? else {
            return Err(SnapshotError::Git(
                "workspace is no longer a git repository".to_string(),
            ));
        };
        Self::changed_between(root, id, &now).await
    }

    async fn changed_between(
        root: &Path,
        id: &SnapshotId,
        now: &SnapshotId,
    ) -> Result<Vec<String>, SnapshotError> {
        if now == id {
            return Ok(Vec::new());
        }
        let out = git(
            root,
            &["diff-tree", "-r", "-z", "--name-only", &id.0, &now.0],
            None,
        )
        .await?;
        // Build tools mark their output dirs with CACHEDIR.TAG (cargo's
        // target/, restic, …). Artifacts under such dirs are incidental to
        // running a build/test command, not workspace mutations — reporting
        // them breaks scope checks and file budgets with hundreds of paths.
        let mut cache_dirs: std::collections::HashSet<PathBuf> = std::collections::HashSet::new();
        let changed: Vec<String> = nul_paths(out)
            .into_iter()
            .filter(|path| !in_cache_dir(root, Path::new(path), &mut cache_dirs))
            .collect();
        Ok(changed)
    }

    /// Persist `id` under `.git` so a crashed run can still be rolled back by
    /// hand (`git read-tree <sha> && git checkout-index -af`).
    pub async fn persist_last(root: &Path, id: &SnapshotId) -> Result<(), SnapshotError> {
        let Some(git_dir) = git_dir(root).await else {
            return Err(SnapshotError::Git("not a git repository".to_string()));
        };
        let dir = git_dir.join("leveler");
        std::fs::create_dir_all(&dir)?;
        std::fs::write(dir.join("last-command-snapshot"), format!("{}\n", id.0))?;
        Ok(())
    }
}

/// The repository's `.git` directory, or `None` when `root` is not a git
/// repository (or git is unavailable — logged, not swallowed).
///
/// `root` must BE the repository toplevel, not merely inside one:
/// `rev-parse` walks upward, so a workspace launched in a subdirectory of
/// some enclosing repo would otherwise capture/restore the whole OUTER tree —
/// wrong scope, and a restore could delete files far outside the workspace.
/// (The failure you'd see first: `git add -A .` erroring because the whole
/// cwd is ignored by the outer repo's .gitignore.)
async fn git_dir(root: &Path) -> Option<PathBuf> {
    let mut command = tokio::process::Command::new("git");
    command
        .args(["rev-parse", "--absolute-git-dir", "--show-toplevel"])
        .current_dir(root);
    scrub_credentials(&mut command);
    let out = command.output().await;
    match out {
        Ok(out) if out.status.success() => {
            let stdout = String::from_utf8_lossy(&out.stdout);
            let mut lines = stdout.lines();
            let dir = lines.next()?.trim().to_string();
            let toplevel = PathBuf::from(lines.next()?.trim());
            let root_real = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
            let top_real = std::fs::canonicalize(&toplevel).unwrap_or(toplevel);
            if root_real != top_real {
                tracing::debug!(
                    workspace = %root.display(),
                    toplevel = %top_real.display(),
                    "workspace is a subdirectory of an enclosing git repo; \
                     snapshots disabled (transcript-only checkpoints)"
                );
                return None;
            }
            Some(PathBuf::from(dir))
        }
        Ok(_) => None,
        Err(error) => {
            tracing::warn!("git unavailable, workspace snapshots disabled: {error}");
            None
        }
    }
}

async fn ensure_restore_scope(
    root: &Path,
    in_snapshot: &HashSet<PathBuf>,
) -> Result<(), SnapshotError> {
    // A legacy empty-index capture could omit a tracked ignored file.
    // Its absence is insufficient evidence that rollback may delete it.
    let ignored = ignored_tracked(root, None).await?;
    for path in ignored.difference(in_snapshot) {
        match root.join(path).symlink_metadata() {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e.into()),
            Ok(_) => {
                return Err(SnapshotError::Git(format!(
                    "cannot safely restore: tracked ignored path absent from snapshot: {}",
                    path.display()
                )));
            }
        }
    }
    Ok(())
}

/// Stage the working tree in `index` and write its tree object.
async fn capture_with_index(root: &Path, index: &Path) -> Result<String, SnapshotError> {
    // git add respects ignore rules only for paths missing from its index.
    // Reconcile that subset with the real index on both warm and cold captures.
    let (tracked, cached) = tokio::try_join!(
        ignored_tracked(root, None),
        ignored_tracked(root, Some(index))
    )?;
    if cached != tracked {
        use std::io::{Seek, Write};
        for (flags, paths) in [
            (&["--force-remove"][..], cached.difference(&tracked)),
            (&["--add", "--remove"][..], tracked.difference(&cached)),
        ] {
            let mut paths = paths.peekable();
            if paths.peek().is_none() {
                continue;
            }
            let mut input = tempfile::tempfile()?;
            for path in paths {
                input.write_all(path.as_os_str().as_encoded_bytes())?;
                input.write_all(&[0])?;
            }
            input.rewind()?;
            let mut args = vec!["update-index"];
            args.extend(flags);
            args.extend(["-z", "--stdin"]);
            git_output(root, &args, Some(index), Some(input)).await?;
        }
    }
    git(root, &["add", "-A", "."], Some(index)).await?;
    git(root, &["write-tree"], Some(index)).await
}

/// Run git in `root`, optionally against a scratch index, returning stdout.
async fn git(root: &Path, args: &[&str], index: Option<&Path>) -> Result<String, SnapshotError> {
    String::from_utf8(git_output(root, args, index, None).await?)
        .map_err(|_| SnapshotError::Git("git returned a path not representable as UTF-8".into()))
}

async fn ignored_tracked(
    root: &Path,
    index: Option<&Path>,
) -> Result<HashSet<PathBuf>, SnapshotError> {
    git_paths(
        root,
        &[
            "ls-files",
            "-z",
            "--cached",
            "--ignored",
            "--exclude-standard",
        ],
        index,
    )
    .await
}

async fn git_paths(
    root: &Path,
    args: &[&str],
    index: Option<&Path>,
) -> Result<HashSet<PathBuf>, SnapshotError> {
    let raw = git_output(root, args, index, None).await?;
    raw.split(|byte| *byte == 0)
        .filter(|p| !p.is_empty())
        .map(|bytes| {
            #[cfg(unix)]
            {
                use std::os::unix::ffi::OsStrExt;
                Ok(PathBuf::from(std::ffi::OsStr::from_bytes(bytes)))
            }
            #[cfg(not(unix))]
            {
                std::str::from_utf8(bytes)
                    .map(PathBuf::from)
                    .map_err(|_| SnapshotError::Git("invalid Git path".into()))
            }
        })
        .collect()
}

async fn git_output(
    root: &Path,
    args: &[&str],
    index: Option<&Path>,
    input: Option<std::fs::File>,
) -> Result<Vec<u8>, SnapshotError> {
    let mut cmd = tokio::process::Command::new("git");
    cmd.args(args).current_dir(root);
    if let Some(input) = input {
        cmd.stdin(input);
    }
    scrub_credentials(&mut cmd);
    if let Some(index) = index {
        cmd.env("GIT_INDEX_FILE", index);
    }
    let out = cmd
        .output()
        .await
        .map_err(|e| SnapshotError::Git(format!("failed to run git {args:?}: {e}")))?;
    if !out.status.success() {
        return Err(SnapshotError::Git(format!(
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    Ok(out.stdout)
}

/// Split git's `-z` output (NUL-terminated paths) into owned strings.
fn nul_paths(out: String) -> Vec<String> {
    out.split('\0')
        .filter(|p| !p.is_empty())
        .map(str::to_string)
        .collect()
}

fn scrub_credentials(command: &mut tokio::process::Command) {
    command.env_clear();
    command.envs(leveler_core::scrubbed_environment());
}

/// Whether `path` (relative to `root`) lies inside a directory marked with
/// CACHEDIR.TAG, memoizing positive hits. The tag file itself counts too.
fn in_cache_dir(
    root: &Path,
    path: &Path,
    cache_dirs: &mut std::collections::HashSet<PathBuf>,
) -> bool {
    let mut dir = PathBuf::new();
    let mut components: Vec<_> = path.components().collect();
    // The last component is the file itself; its parents are candidate dirs.
    components.pop();
    for component in components {
        dir.push(component);
        if cache_dirs.contains(&dir) {
            return true;
        }
        if root.join(&dir).join("CACHEDIR.TAG").is_file() {
            cache_dirs.insert(dir.clone());
            return true;
        }
    }
    // A change to the tag file itself is also cache noise.
    path.file_name().is_some_and(|name| name == "CACHEDIR.TAG")
}

static TEMP_ORDINAL: AtomicU64 = AtomicU64::new(0);

/// A unique temp path for a scratch git index.
///
/// A test or a misconfigured host can supply an empty temp directory; falling
/// back to the process temp dir keeps the scratch index out of the workspace,
/// where `git add` would otherwise capture it.
fn temp_index_path() -> PathBuf {
    let captured = leveler_core::environment().temp_dir();
    let base = if captured.as_os_str().is_empty() {
        std::env::temp_dir()
    } else {
        captured.to_path_buf()
    };
    base.join(format!(
        "leveler-snap-index-{}-{}",
        std::process::id(),
        TEMP_ORDINAL.fetch_add(1, Ordering::Relaxed)
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn sh(root: &Path, script: &str) {
        let out = tokio::process::Command::new("sh")
            .arg("-c")
            .arg(script)
            .current_dir(root)
            .output()
            .await
            .unwrap();
        assert!(
            out.status.success(),
            "script failed: {script}\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    /// A HEAD move explains the paths whose content it brought in — and only
    /// those. A file the same command left dirty afterwards was written by the
    /// command, not by the move, so it is NOT explained.
    #[tokio::test]
    async fn a_head_move_explains_only_the_paths_it_left_clean() {
        let dir = leveler_test_support::git::scratch_repo();
        sh(
            dir.path(),
            "echo one > a.txt && echo keep > b.txt && git add -A && git commit -qm init",
        )
        .await;
        sh(
            dir.path(),
            "git switch -qc feat && echo two > a.txt && echo new > c.txt \
             && git add -A && git commit -qm feat && git switch -q -",
        )
        .await;

        let before = WorkspaceSnapshot::head_commit(dir.path())
            .await
            .expect("a repository with a commit has a HEAD");
        sh(dir.path(), "git switch -q feat").await;
        let after = WorkspaceSnapshot::head_commit(dir.path()).await.unwrap();

        assert_ne!(before, after, "the switch must move HEAD");

        let mut explained =
            WorkspaceSnapshot::paths_explained_by_head_move(dir.path(), &before, &after)
                .await
                .unwrap();
        explained.sort();
        assert_eq!(explained, vec!["a.txt".to_string(), "c.txt".to_string()]);

        // The same paths, but one of them dirtied afterwards: that one is the
        // command's own writing and must stop being explained by the move.
        sh(dir.path(), "echo dirty > a.txt").await;
        let explained =
            WorkspaceSnapshot::paths_explained_by_head_move(dir.path(), &before, &after)
                .await
                .unwrap();
        assert_eq!(explained, vec!["c.txt".to_string()]);
    }

    #[tokio::test]
    async fn capture_uses_a_persistent_index_and_stays_correct_on_reuse() {
        // The persistent index (git's stat cache) is the performance fix; this
        // guards that reusing it does not corrupt capture results.
        let dir = leveler_test_support::git::scratch_repo();
        sh(
            dir.path(),
            "echo one > a.txt && git add -A && git commit -qm init",
        )
        .await;

        let first = WorkspaceSnapshot::capture(dir.path())
            .await
            .unwrap()
            .unwrap();
        // The index is persisted under .git/leveler, not a throwaway temp file.
        assert!(
            dir.path().join(".git/leveler/snapshot.index").is_file(),
            "capture must reuse a persistent per-repo index"
        );

        // An unchanged tree re-captures to the SAME tree (reused index is sound).
        let again = WorkspaceSnapshot::capture(dir.path())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(first, again);

        // A change after reuse is still detected against the reused index.
        sh(dir.path(), "echo two > a.txt && echo x > b.txt").await;
        let mut changed = WorkspaceSnapshot::changed_since(dir.path(), &first)
            .await
            .unwrap();
        changed.sort();
        assert_eq!(changed, vec!["a.txt".to_string(), "b.txt".to_string()]);
    }

    #[tokio::test]
    async fn capture_recovers_when_the_shared_index_went_stale() {
        // The persistent index is an optimization. An external `git gc`/`prune`
        // can remove objects it still references, and the index itself can be
        // left unusable; a capture must re-hash with a fresh index rather than
        // fail the command's settlement.
        let dir = leveler_test_support::git::scratch_repo();
        sh(
            dir.path(),
            "echo one > a.txt && git add -A && git commit -qm init",
        )
        .await;
        let first = WorkspaceSnapshot::capture(dir.path())
            .await
            .unwrap()
            .unwrap();
        let index = dir.path().join(".git/leveler/snapshot.index");
        std::fs::write(&index, b"stale index").unwrap();

        let again = WorkspaceSnapshot::capture(dir.path())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(first, again, "a fresh index must recover the same tree");
    }

    #[tokio::test]
    async fn snapshot_tracks_ignored_index_entries_without_staging_worktree_edits() {
        let dir = leveler_test_support::git::scratch_repo();
        let root = dir.path();
        let known = root.join("known.txt");
        sh(
            root,
            "echo staged > known.txt && git add known.txt && echo '*.txt' > .gitignore",
        )
        .await;
        std::fs::write(root.join("untracked.txt"), "private").unwrap();
        for stage in ["first", "reuse", "retry"] {
            if stage == "retry" {
                std::fs::write(root.join(".git/leveler/snapshot.index"), "damaged").unwrap();
            }
            std::fs::write(&known, stage).unwrap();
            let snap = WorkspaceSnapshot::capture(root).await.unwrap().unwrap();
            std::fs::write(&known, "later").unwrap();
            std::fs::write(root.join("untracked.txt"), "keep").unwrap();
            WorkspaceSnapshot::restore(root, &snap).await.unwrap();
            assert_eq!(std::fs::read_to_string(&known).unwrap(), stage);
            assert_eq!(
                git(root, &["show", ":known.txt"], None).await.unwrap(),
                "staged\n"
            );
            assert_eq!(
                std::fs::read_to_string(root.join("untracked.txt")).unwrap(),
                "keep"
            );
        }
    }

    #[tokio::test]
    async fn snapshot_preserves_special_paths_in_diffs_and_rollback() {
        let dir = leveler_test_support::git::scratch_repo();
        let root = dir.path();
        let snap = WorkspaceSnapshot::capture(root).await.unwrap().unwrap();
        let names = [
            "新增.txt",
            #[cfg(unix)]
            "quote\"and\nnewline",
        ];
        for name in names {
            std::fs::write(root.join(name), "created").unwrap();
        }
        let changed = WorkspaceSnapshot::changed_since(root, &snap).await.unwrap();
        WorkspaceSnapshot::restore(root, &snap).await.unwrap();
        for name in names {
            assert!(changed.iter().any(|path| path == name), "{changed:?}");
            assert!(!root.join(name).exists());
        }
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn snapshot_never_substitutes_a_lossy_path() {
        use std::os::unix::ffi::OsStrExt;
        let dir = leveler_test_support::git::scratch_repo();
        let root = dir.path();
        let raw = root.join(std::ffi::OsStr::from_bytes(b"file-\xff"));
        std::fs::write(root.join("file-�"), "existing").unwrap();
        let snap = WorkspaceSnapshot::capture(root).await.unwrap().unwrap();
        std::fs::write(&raw, "new").unwrap();
        assert!(WorkspaceSnapshot::changed_since(root, &snap).await.is_err());
        WorkspaceSnapshot::restore(root, &snap).await.unwrap();
        assert!(!raw.exists());
        assert_eq!(
            std::fs::read_to_string(root.join("file-�")).unwrap(),
            "existing"
        );
    }

    #[tokio::test]
    async fn snapshot_with_ambiguous_missing_ignored_entry_refuses_deletion() {
        let dir = leveler_test_support::git::scratch_repo();
        let root = dir.path();
        sh(
            root,
            "echo keep > known.txt && git add known.txt && echo known.txt > .gitignore",
        )
        .await;
        // Simulate a legacy snapshot created from an empty private index.
        let index = root.join(".git/legacy.index");
        git(root, &["add", "-A", "."], Some(&index)).await.unwrap();
        let snap = SnapshotId(
            git(root, &["write-tree"], Some(&index))
                .await
                .unwrap()
                .trim()
                .into(),
        );
        assert!(WorkspaceSnapshot::restore(root, &snap).await.is_err());
        std::fs::remove_file(root.join(".gitignore")).unwrap();
        assert!(WorkspaceSnapshot::restore(root, &snap).await.is_err());
        assert_eq!(
            std::fs::read_to_string(root.join("known.txt")).unwrap(),
            "keep\n"
        );
    }

    #[tokio::test]
    async fn snapshot_drops_now_ignored_untracked_entries_from_a_warm_index() {
        let dir = leveler_test_support::git::scratch_repo();
        let root = dir.path();
        std::fs::write(root.join("local"), "initial").unwrap();
        WorkspaceSnapshot::capture(root).await.unwrap();
        std::fs::write(root.join(".gitignore"), "local\n").unwrap();
        let snap = WorkspaceSnapshot::capture(root).await.unwrap().unwrap();
        std::fs::write(root.join("local"), "ignored").unwrap();
        WorkspaceSnapshot::restore(root, &snap).await.unwrap();
        assert_eq!(
            std::fs::read_to_string(root.join("local")).unwrap(),
            "ignored"
        );
    }

    #[tokio::test]
    async fn capture_and_restore_recovers_deletes_and_creates() {
        let dir = leveler_test_support::git::scratch_repo();
        sh(
            dir.path(),
            "echo original > file.txt && git add -A && git commit -qm init",
        )
        .await;
        // An untracked file present at capture time must be restored too.
        sh(dir.path(), "echo untracked > extra.txt").await;

        let snap = WorkspaceSnapshot::capture(dir.path())
            .await
            .unwrap()
            .expect("git repo must be snapshottable");

        sh(
            dir.path(),
            "rm file.txt extra.txt && echo new > created.txt",
        )
        .await;
        WorkspaceSnapshot::restore(dir.path(), &snap).await.unwrap();

        assert_eq!(
            std::fs::read_to_string(dir.path().join("file.txt")).unwrap(),
            "original\n"
        );
        assert_eq!(
            std::fs::read_to_string(dir.path().join("extra.txt")).unwrap(),
            "untracked\n"
        );
        assert!(
            !dir.path().join("created.txt").exists(),
            "files created after the snapshot must be removed on restore"
        );
    }

    #[tokio::test]
    async fn changed_since_reports_command_mutations() {
        let dir = leveler_test_support::git::scratch_repo();
        sh(
            dir.path(),
            "echo one > a.txt && git add -A && git commit -qm init",
        )
        .await;
        let snap = WorkspaceSnapshot::capture(dir.path())
            .await
            .unwrap()
            .unwrap();

        sh(dir.path(), "echo two > a.txt && echo x > b.txt").await;
        let mut changed = WorkspaceSnapshot::changed_since(dir.path(), &snap)
            .await
            .unwrap();
        changed.sort();
        assert_eq!(changed, vec!["a.txt".to_string(), "b.txt".to_string()]);
    }

    #[tokio::test]
    async fn cache_directories_are_not_reported_as_mutations() {
        // Build tools mark their output dirs with CACHEDIR.TAG (cargo's
        // target/, restic, etc.). A command that runs `cargo test` must not
        // pollute modified_files with hundreds of artifacts — they break
        // scope checks and file budgets.
        let dir = leveler_test_support::git::scratch_repo();
        sh(
            dir.path(),
            "echo one > a.txt && git add -A && git commit -qm init",
        )
        .await;
        let snap = WorkspaceSnapshot::capture(dir.path())
            .await
            .unwrap()
            .unwrap();

        sh(
            dir.path(),
            "mkdir -p target/deps &&              printf 'Signature: 8a477f597d28d172789f06886806bc55' > target/CACHEDIR.TAG &&              echo obj > target/deps/x.o && echo two > a.txt",
        )
        .await;
        let changed = WorkspaceSnapshot::changed_since(dir.path(), &snap)
            .await
            .unwrap();
        assert_eq!(
            changed,
            vec!["a.txt".to_string()],
            "cache-dir artifacts must be filtered out"
        );
    }

    #[tokio::test]
    async fn unchanged_tree_reports_nothing() {
        let dir = leveler_test_support::git::scratch_repo();
        sh(
            dir.path(),
            "echo one > a.txt && git add -A && git commit -qm init",
        )
        .await;
        let snap = WorkspaceSnapshot::capture(dir.path())
            .await
            .unwrap()
            .unwrap();
        let changed = WorkspaceSnapshot::changed_since(dir.path(), &snap)
            .await
            .unwrap();
        assert!(changed.is_empty());
    }

    #[tokio::test]
    async fn non_git_dir_is_not_snapshottable() {
        let dir = tempfile::tempdir().unwrap();
        let snap = WorkspaceSnapshot::capture(dir.path()).await.unwrap();
        assert!(snap.is_none());
    }

    #[tokio::test]
    async fn persist_last_writes_under_git_dir() {
        let dir = leveler_test_support::git::scratch_repo();
        sh(
            dir.path(),
            "echo one > a.txt && git add -A && git commit -qm init",
        )
        .await;
        let snap = WorkspaceSnapshot::capture(dir.path())
            .await
            .unwrap()
            .unwrap();
        WorkspaceSnapshot::persist_last(dir.path(), &snap)
            .await
            .unwrap();
        let recorded =
            std::fs::read_to_string(dir.path().join(".git/leveler/last-command-snapshot")).unwrap();
        assert_eq!(recorded.trim(), snap.0);
    }

    /// Launching in a subdirectory of some enclosing repo must NOT snapshot
    /// that outer repo: `git rev-parse` walks up, so without the toplevel
    /// check the capture/restore scope silently becomes the whole outer tree
    /// (restore could then delete files far outside the workspace).
    #[tokio::test]
    async fn subdirectory_of_an_outer_repo_is_not_treated_as_a_git_workspace() {
        let outer = leveler_test_support::git::scratch_repo();
        let sub = outer.path().join("nested/workdir");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(sub.join("f.txt"), "x").unwrap();

        let captured = WorkspaceSnapshot::capture(&sub).await.unwrap();
        assert_eq!(
            captured, None,
            "a subdir of an enclosing repo must degrade to transcript-only              checkpoints, never snapshot the outer repository"
        );
    }
    #[tokio::test]
    async fn scoped_accounting_never_attributes_another_owners_concurrent_write() {
        let dir = leveler_test_support::git::scratch_repo();
        std::fs::create_dir(dir.path().join("owned")).unwrap();
        std::fs::write(dir.path().join("owned/before"), "original").unwrap();
        std::fs::write(dir.path().join("foreign"), "original").unwrap();
        let root = dir.path().to_path_buf();
        let scope = crate::WriteScope::ScopedWorkspace {
            allowed: vec![root.join("owned")],
            root: root.clone(),
            excluded: Vec::new(),
        };
        let baseline = WorkspaceSnapshot::capture_for_scope(&root, &scope)
            .await
            .unwrap()
            .unwrap();
        std::fs::write(root.join("owned/before"), "own write").unwrap();
        std::fs::write(root.join("foreign"), "other owner's write").unwrap();
        assert_eq!(
            WorkspaceSnapshot::changed_since_for_scope(&root, &baseline, &scope)
                .await
                .unwrap(),
            vec!["owned/before"]
        );
        assert_eq!(
            std::fs::read_to_string(root.join("foreign")).unwrap(),
            "other owner's write"
        );
    }
}
