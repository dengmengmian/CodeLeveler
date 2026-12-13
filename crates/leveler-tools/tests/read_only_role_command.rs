//! A read-only role's `command` is an OS-confined execution, not a prompt
//! instruction.
//!
//! These run a REAL platform shell through the same `CommandTool` every agent
//! uses. They are the acceptance evidence for the role ceiling: reads and Git
//! queries succeed, every workspace mutation fails in the kernel, and Full
//! does not lift the boundary.

use std::path::Path;
use std::sync::Arc;

use leveler_execution::{PermissionProfile, Workspace};
use leveler_tools::{Capabilities, ToolContext, ToolRegistry, core_surface};
use tokio_util::sync::CancellationToken;

fn registry() -> ToolRegistry {
    core_surface(&Capabilities::in_process(Arc::new(
        leveler_core::environment().clone(),
    )))
}

fn context(root: &Path, profile: PermissionProfile) -> ToolContext {
    ToolContext::new(Workspace::new(root).unwrap(), profile).with_role_read_only(true)
}

async fn run(ctx: ToolContext, line: &str) -> leveler_tools::ToolOutput {
    registry()
        .execute(
            "command",
            serde_json::json!({"command": line}),
            ctx,
            CancellationToken::new(),
        )
        .await
        .expect("the tool contract itself is valid")
}

fn git(root: &Path, args: &[&str]) {
    let out = std::process::Command::new("git")
        .args(args)
        .current_dir(root)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
}

fn repo() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    git(dir.path(), &["init", "-q"]);
    git(dir.path(), &["config", "user.email", "t@t"]);
    git(dir.path(), &["config", "user.name", "t"]);
    std::fs::write(dir.path().join("a.rs"), "fn a() {}\n").unwrap();
    git(dir.path(), &["add", "."]);
    git(dir.path(), &["commit", "-qm", "base"]);
    dir
}

#[tokio::test]
async fn reads_searches_and_git_queries_succeed() {
    let repo = repo();
    let ctx = context(repo.path(), PermissionProfile::FullAccess);

    // Double quotes group in both `sh -c` and `cmd /C`; single quotes are
    // literal to cmd and would break the Windows acceptance run.
    let grep = run(ctx.clone(), "git grep -n \"fn a\"").await;
    assert!(!grep.is_error, "{grep:?}");
    assert!(grep.content.contains("a.rs"), "{grep:?}");
    assert!(grep.content.contains("exit: 0"), "{grep:?}");

    let status = run(ctx.clone(), "git status --short").await;
    assert!(!status.is_error, "{status:?}");
    assert!(status.content.contains("exit: 0"), "{status:?}");

    let log = run(ctx, "git log --oneline -1").await;
    assert!(!log.is_error, "{log:?}");
    assert!(log.content.contains("base"), "{log:?}");
}

/// FullAccess is the strongest user grant. It must not turn a read-only
/// role's zero-write ceiling into a writable workspace.
#[tokio::test]
async fn full_access_still_cannot_write_or_delete_the_workspace() {
    let repo = repo();
    let ctx = context(repo.path(), PermissionProfile::FullAccess);

    let create = run(ctx.clone(), "echo x > created.txt").await;
    assert!(
        create.is_error,
        "a shell redirection must fail under WriteScope::None: {create:?}"
    );
    assert!(
        !repo.path().join("created.txt").exists(),
        "the shell must not have written the file"
    );

    let remove = run(
        ctx.clone(),
        if cfg!(windows) { "del a.rs" } else { "rm a.rs" },
    )
    .await;
    assert!(remove.is_error, "rm must fail: {remove:?}");
    assert!(repo.path().join("a.rs").exists(), "a.rs must survive");

    let mv = run(
        ctx,
        if cfg!(windows) {
            "move a.rs moved.rs"
        } else {
            "mv a.rs moved.rs"
        },
    )
    .await;
    assert!(mv.is_error, "mv must fail: {mv:?}");
    assert!(repo.path().join("a.rs").exists(), "a.rs must survive");
}

/// Git metadata is a protected state, not an ordinary write root.
#[tokio::test]
async fn full_access_still_cannot_mutate_git_state() {
    let repo = repo();
    std::fs::write(repo.path().join("b.rs"), "fn b() {}\n").unwrap();
    let ctx = context(repo.path(), PermissionProfile::FullAccess);
    let before = git_stdout(repo.path(), &["rev-parse", "HEAD"]);

    let add = run(ctx.clone(), "git add b.rs").await;
    assert!(add.is_error, "git add must fail: {add:?}");
    let commit = run(ctx.clone(), "git commit -m nope").await;
    assert!(commit.is_error, "git commit must fail: {commit:?}");
    let checkout = run(ctx, "git checkout -- a.rs").await;
    assert!(checkout.is_error, "git checkout must fail: {checkout:?}");

    assert_eq!(
        git_stdout(repo.path(), &["rev-parse", "HEAD"]),
        before,
        "HEAD must not move"
    );
    let status = git_stdout(repo.path(), &["status", "--porcelain"]);
    assert_eq!(
        status.trim(),
        "?? b.rs",
        "the index must be unchanged; only the untracked fixture remains"
    );
}

/// A detached process would outlive the role and the reviewed object; the
/// role cannot hold the lifecycle tools either.
#[tokio::test]
async fn background_is_refused() {
    let repo = repo();
    let ctx = context(repo.path(), PermissionProfile::FullAccess);
    let out = registry()
        .execute(
            "command",
            serde_json::json!({"command": "sleep 30", "background": true}),
            ctx,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert!(out.is_error, "{out:?}");
    assert!(out.content.contains("read-only role"), "{out:?}");
}

fn git_stdout(root: &Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .args(args)
        .current_dir(root)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
    String::from_utf8_lossy(&out.stdout).into_owned()
}
