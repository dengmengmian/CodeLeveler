//! Safety-equivalence gate for retiring the dedicated file-operation and
//! read-only Git tools into `command`.
//!
//! These tests do not assert that `command` is "the same code" as the retired
//! tools. They assert the facts the retired tools promised, observed through
//! the path a model actually reaches: workspace writes, post-command audit of
//! deleted/moved paths, and git-snapshot rollback. A non-git workspace is the
//! documented limitation and is asserted as such rather than hidden.

use leveler_execution::{PermissionProfile, SnapshotId, Workspace, WorkspaceSnapshot};
use leveler_tools::ToolContext;
use leveler_tools::default_registry;
use tokio_util::sync::CancellationToken;

fn context(root: &std::path::Path, profile: PermissionProfile) -> ToolContext {
    ToolContext::new(Workspace::new(root).unwrap(), profile)
}

async fn command(ctx: &ToolContext, line: &str) -> leveler_tools::ToolOutput {
    default_registry()
        .execute(
            "command",
            serde_json::json!({"command": line}),
            ctx.clone(),
            CancellationToken::new(),
        )
        .await
        .unwrap_or_else(|error| panic!("command failed: {error}"))
}

/// The platform shell's delete/move commands. The tests check command-driven
/// mutation auditing, not POSIX utilities; Windows has no `rm`/`mv` on a
/// standard PATH and its Git-Bash MSYS copies cannot run in the sandbox.
fn delete_command(path: &str) -> String {
    if cfg!(windows) {
        format!("del {path}")
    } else {
        format!("rm {path}")
    }
}

fn move_command(from: &str, to: &str) -> String {
    if cfg!(windows) {
        format!("move /Y {from} {to}")
    } else {
        format!("mv {from} {to}")
    }
}

fn scratch_repo() -> tempfile::TempDir {
    let repo = tempfile::Builder::new()
        .prefix("leveler-shell-migration-")
        .tempdir()
        .unwrap();
    leveler_test_support::git::run(repo.path(), &["init", "-q"]);
    leveler_test_support::git::run(repo.path(), &["config", "user.email", "test@example.com"]);
    leveler_test_support::git::run(repo.path(), &["config", "user.name", "Test"]);
    // Snapshot restore checks out through Git; isolate the fixture from a host
    // `core.autocrlf=true` setting so the original bytes round-trip.
    leveler_test_support::git::run(repo.path(), &["config", "core.autocrlf", "false"]);
    repo
}

/// A model that deletes a file through `command` gets the same workspace
/// mutation fact the retired `delete_file` produced: the file is gone, the
/// path is in `modified_files`, and the pre-command snapshot restores it.
#[tokio::test]
async fn command_deletion_is_audited_and_restorable_from_the_workspace_snapshot() {
    let repo = scratch_repo();
    std::fs::write(repo.path().join("doomed.txt"), "precious\n").unwrap();
    let ctx = context(repo.path(), PermissionProfile::Assisted);

    let out = command(&ctx, &delete_command("doomed.txt")).await;
    assert!(!out.is_error, "{out:?}");
    assert!(!repo.path().join("doomed.txt").exists());

    let modified = out.metadata["modified_files"]
        .as_array()
        .expect("modified_files");
    assert!(
        modified.iter().any(|path| path == "doomed.txt"),
        "deletion must be audited: {:?}",
        out.metadata
    );
    let snapshot = out.metadata["workspace_snapshot"]
        .as_str()
        .expect("a git workspace records its pre-command snapshot")
        .to_string();

    WorkspaceSnapshot::restore(repo.path(), &SnapshotId(snapshot.clone()))
        .await
        .unwrap();
    assert_eq!(
        std::fs::read_to_string(repo.path().join("doomed.txt")).unwrap(),
        "precious\n",
        "rollback must recover the deleted bytes"
    );
}

/// A move is audited as both paths and is restorable: the destination is
/// removed and the source is rewritten by the same snapshot restore.
#[tokio::test]
async fn command_move_is_audited_and_restorable_from_the_workspace_snapshot() {
    let repo = scratch_repo();
    std::fs::write(repo.path().join("from.txt"), "content\n").unwrap();
    let ctx = context(repo.path(), PermissionProfile::Assisted);

    let out = command(&ctx, &move_command("from.txt", "to.txt")).await;
    assert!(!out.is_error, "{out:?}");
    assert!(!repo.path().join("from.txt").exists());
    assert_eq!(
        std::fs::read_to_string(repo.path().join("to.txt")).unwrap(),
        "content\n"
    );

    let modified: Vec<String> = out.metadata["modified_files"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|path| path.as_str().map(str::to_string))
        .collect();
    assert!(
        modified.iter().any(|path| path == "from.txt"),
        "{modified:?}"
    );
    assert!(modified.iter().any(|path| path == "to.txt"), "{modified:?}");
    let snapshot = out.metadata["workspace_snapshot"]
        .as_str()
        .expect("a git workspace records its pre-command snapshot")
        .to_string();

    WorkspaceSnapshot::restore(repo.path(), &SnapshotId(snapshot.clone()))
        .await
        .unwrap();
    assert_eq!(
        std::fs::read_to_string(repo.path().join("from.txt")).unwrap(),
        "content\n"
    );
    assert!(!repo.path().join("to.txt").exists());
}

/// Without a git baseline there is no workspace snapshot. The command still
/// runs under the OS write scope and its mutation is visible in the workspace,
/// but the result must say that it cannot be rolled back. This is the known
/// limit that must be reported, never presented as equivalent recovery.
#[tokio::test]
async fn a_non_git_workspace_reports_that_a_command_mutation_cannot_be_rolled_back() {
    let dir = tempfile::Builder::new()
        .prefix("leveler-shell-migration-plain-")
        .tempdir()
        .unwrap();
    std::fs::write(dir.path().join("doomed.txt"), "content\n").unwrap();
    let ctx = context(dir.path(), PermissionProfile::Assisted);

    let out = command(&ctx, &delete_command("doomed.txt")).await;
    assert!(!out.is_error, "{out:?}");
    assert!(!dir.path().join("doomed.txt").exists());
    assert!(
        out.content
            .contains("a workspace mutation baseline was unavailable"),
        "the result must state the rollback limit: {}",
        out.content
    );
    assert!(
        out.metadata["workspace_snapshot"].is_null(),
        "no snapshot id may be invented: {:?}",
        out.metadata
    );
}

/// The retired read-only Git tools were Safe: they never prompted and never
/// wrote. `git status`/`git diff` through `command` must stay ordinary
/// workspace commands for both confined profiles, and must report the same
/// working-tree facts.
#[tokio::test]
async fn git_status_and_diff_through_command_are_ordinary_reads() {
    let repo = scratch_repo();
    std::fs::write(repo.path().join("tracked.txt"), "before\n").unwrap();
    leveler_test_support::git::run(repo.path(), &["add", "-A"]);
    leveler_test_support::git::run(repo.path(), &["commit", "-qm", "init"]);
    std::fs::write(repo.path().join("tracked.txt"), "after\n").unwrap();
    let ctx = context(repo.path(), PermissionProfile::Assisted);

    let status = command(&ctx, "git status --porcelain=v1 --branch").await;
    assert!(!status.is_error, "{status:?}");
    assert!(status.content.contains("tracked.txt"), "{}", status.content);

    let diff = command(&ctx, "git diff").await;
    assert!(!diff.is_error, "{diff:?}");
    assert!(diff.content.contains("-before"), "{}", diff.content);
    assert!(diff.content.contains("+after"), "{}", diff.content);
}

/// GAP EVIDENCE, not a desired contract: `mv` through `command` replaces an
/// existing destination without a refusal. The dedicated `move_file` refuses
/// this. If command ever gains a host-level no-clobber guarantee, this test
/// must fail and the retirement decision can be reopened.
#[tokio::test]
async fn command_move_can_overwrite_an_existing_destination() {
    let repo = scratch_repo();
    std::fs::write(repo.path().join("source.txt"), "new content\n").unwrap();
    std::fs::write(repo.path().join("target.txt"), "old content\n").unwrap();
    let ctx = context(repo.path(), PermissionProfile::Assisted);

    let out = command(&ctx, &move_command("source.txt", "target.txt")).await;
    assert!(!out.is_error, "{out:?}");
    assert!(!repo.path().join("source.txt").exists());
    assert_eq!(
        std::fs::read_to_string(repo.path().join("target.txt")).unwrap(),
        "new content\n",
        "the command path overwrote the existing destination"
    );
}

/// GAP EVIDENCE, not a desired contract: a file that changed after the model
/// read it is still deleted by `rm`. The dedicated `delete_file` refuses that
/// stale deletion. This is the concurrency difference the retirement decision
/// must either accept or preserve.
#[tokio::test]
async fn command_deletion_ignores_a_prior_read_that_went_stale() {
    let repo = scratch_repo();
    std::fs::write(repo.path().join("doomed.txt"), "observed\n").unwrap();
    let ctx = context(repo.path(), PermissionProfile::Assisted);
    default_registry()
        .execute(
            "read",
            serde_json::json!({"path": "doomed.txt"}),
            ctx.clone(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    std::fs::write(
        repo.path().join("doomed.txt"),
        "changed by another writer\n",
    )
    .unwrap();

    let out = command(&ctx, &delete_command("doomed.txt")).await;
    assert!(!out.is_error, "{out:?}");
    assert!(
        !repo.path().join("doomed.txt").exists(),
        "the command path does not compare against the model's last read"
    );
}
