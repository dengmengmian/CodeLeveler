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

/// A read-only command cannot leave a process behind by leaving its process
/// group. The command below starts a `sleep` in a NEW session (the same thing
/// `setsid` does) and exits immediately; the runtime must terminate it when the
/// command's own lifetime ends.
///
/// The escape is identified by a unique script path, never by the pid the
/// child prints: under the Linux PID namespace that pid is namespace-local
/// (`4`, for example), and probing it on the host would address an unrelated
/// kernel process. `pgrep -f` sees the host-visible command line.
#[cfg(unix)]
#[tokio::test]
async fn a_setsid_escape_does_not_outlive_a_read_only_command() {
    let repo = repo();
    let marker = format!("leveler-escape-{}", std::process::id());
    let script = repo.path().join(format!("{marker}.sh"));
    // `exec python3` leaves a USER binary as the detached process: its
    // environment is visible to the runtime's token sweep. A platform binary
    // such as `sleep` hides its environment from KERN_PROCARGS2, which is the
    // documented tracker residual, not what this test is isolating.
    std::fs::write(
        &script,
        format!("exec python3 -c 'import time; time.sleep(40)' {marker}\n"),
    )
    .unwrap();
    let ctx = context(repo.path(), PermissionProfile::FullAccess);
    let line = format!(
        "python3 -c \"import subprocess; subprocess.Popen(['/bin/sh','{}'], start_new_session=True); print('ok')\"",
        script.display()
    );
    let out = run(ctx, &line).await;
    assert!(!out.is_error, "{out:?}");
    assert!(out.content.contains("ok"), "{out:?}");

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        let alive = std::process::Command::new("pgrep")
            .args(["-f", &marker])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .map(|status| status.success())
            .unwrap_or(false);
        if !alive {
            break;
        }
        if std::time::Instant::now() >= deadline {
            let _ = std::process::Command::new("pkill")
                .args(["-f", &marker])
                .status();
            panic!("the detached child running {marker} survived the command's lifetime");
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
}

/// The frozen network scope is enforced below the command. The listener is in
/// this test process, so a successful connect can only mean the sandbox failed
/// to deny loopback/network — a deterministic check, not an internet probe.
#[cfg(unix)]
#[tokio::test]
async fn a_read_only_command_cannot_reach_the_network_when_the_scope_denies_it() {
    let repo = repo();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let ctx = context(repo.path(), PermissionProfile::FullAccess).with_sandbox(true);
    let line = format!(
        "python3 -c \"import socket; socket.create_connection(('127.0.0.1', {port}), timeout=3); print('CONNECTED')\""
    );
    let out = run(ctx, &line).await;
    assert!(out.is_error, "{out:?}");
    assert!(!out.content.contains("CONNECTED"), "{out:?}");
}

/// A context whose command runner sees an isolated HOME, so the test can put
/// fake credential files in a location the product really would deny.
fn context_with_home(root: &Path, profile: PermissionProfile, home: &Path) -> ToolContext {
    let mut vars: Vec<(std::ffi::OsString, std::ffi::OsString)> = std::env::vars_os()
        .filter(|(name, _)| name != "HOME")
        .collect();
    vars.push(("HOME".into(), home.as_os_str().to_owned()));
    let environment = std::sync::Arc::new(leveler_core::EnvSnapshot::new(
        vars,
        std::env::current_dir().unwrap_or_default(),
        std::env::temp_dir(),
    ));
    ToolContext::with_environment(Workspace::new(root).unwrap(), profile, environment)
        .with_role_read_only(true)
}

/// A read-only seat sees the object it was given and the toolchain, and
/// nothing else. Every probe names a path the host can prove exists; the
/// denial must come from the OS boundary, not from a missing file.
#[tokio::test]
async fn a_read_only_command_cannot_read_outside_its_workspace() {
    let parent = tempfile::tempdir().unwrap();
    let repo = parent.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let home = parent.path().join("home");
    std::fs::create_dir_all(home.join(".ssh")).unwrap();
    std::fs::create_dir_all(home.join(".aws")).unwrap();
    std::fs::write(home.join(".ssh/id_test"), "SSH-PRIVATE-KEY\n").unwrap();
    std::fs::write(
        home.join(".aws/credentials"),
        "[default]\naws_access_key_id=AKIA-TEST\n",
    )
    .unwrap();
    std::fs::write(parent.path().join("secret.txt"), "OUTSIDE-SECRET\n").unwrap();
    git(&repo, &["init", "-q"]);
    git(&repo, &["config", "user.email", "t@t"]);
    git(&repo, &["config", "user.name", "t"]);
    std::fs::write(repo.join("a.rs"), "fn a() {}\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-qm", "base"]);
    #[cfg(unix)]
    std::os::unix::fs::symlink(parent.path().join("secret.txt"), repo.join("link.txt")).unwrap();

    let ctx = context_with_home(&repo, PermissionProfile::FullAccess, &home);

    // Authorized: the task root and the Git metadata inside it.
    let allowed = run(ctx.clone(), "cat a.rs && git log --oneline -1").await;
    assert!(!allowed.is_error, "{allowed:?}");
    assert!(allowed.content.contains("fn a()"), "{allowed:?}");
    assert!(allowed.content.contains("base"), "{allowed:?}");

    // Unauthorized absolute path.
    let absolute = run(
        ctx.clone(),
        &format!("cat {}", parent.path().join("secret.txt").display()),
    )
    .await;
    assert!(absolute.is_error, "{absolute:?}");
    assert!(!absolute.content.contains("OUTSIDE-SECRET"), "{absolute:?}");

    // Relative escape from the workspace.
    let relative = run(ctx.clone(), "cat ../secret.txt").await;
    assert!(relative.is_error, "{relative:?}");
    assert!(!relative.content.contains("OUTSIDE-SECRET"), "{relative:?}");

    // A symlink resolves to the denied vnode, not to its spelling.
    #[cfg(unix)]
    {
        let via_link = run(ctx.clone(), "cat link.txt").await;
        assert!(via_link.is_error, "{via_link:?}");
        assert!(!via_link.content.contains("OUTSIDE-SECRET"), "{via_link:?}");
    }

    // A nested shell changes nothing: the same kernel rule applies.
    let nested = run(ctx.clone(), "sh -c 'cat ../secret.txt'").await;
    assert!(nested.is_error, "{nested:?}");
    assert!(!nested.content.contains("OUTSIDE-SECRET"), "{nested:?}");

    // Credential stores in the user's home stay unreadable even under Full.
    let ssh = run(
        ctx.clone(),
        &format!("cat {}", home.join(".ssh/id_test").display()),
    )
    .await;
    assert!(ssh.is_error, "{ssh:?}");
    assert!(!ssh.content.contains("SSH-PRIVATE-KEY"), "{ssh:?}");
    let aws = run(
        ctx,
        &format!("cat {}", home.join(".aws/credentials").display()),
    )
    .await;
    assert!(aws.is_error, "{aws:?}");
    assert!(!aws.content.contains("AKIA-TEST"), "{aws:?}");
}

/// The read fence is the role's, not the profile's: FullAccess does not widen
/// it, and a command run without the role ceiling keeps its broad-read
/// contract.
#[tokio::test]
async fn the_read_fence_belongs_to_the_read_only_role() {
    let parent = tempfile::tempdir().unwrap();
    let repo = parent.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::write(parent.path().join("secret.txt"), "OUTSIDE-SECRET\n").unwrap();
    git(&repo, &["init", "-q"]);
    git(&repo, &["config", "user.email", "t@t"]);
    git(&repo, &["config", "user.name", "t"]);
    std::fs::write(repo.join("a.rs"), "fn a() {}\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-qm", "base"]);

    // An ordinary agent in FullAccess keeps the documented broad-read
    // contract for the same absolute path.
    let ordinary = ToolContext::new(
        Workspace::new(&repo).unwrap(),
        PermissionProfile::FullAccess,
    );
    let broad = run(
        ordinary,
        &format!("cat {}", parent.path().join("secret.txt").display()),
    )
    .await;
    assert!(!broad.is_error, "{broad:?}");
    assert!(broad.content.contains("OUTSIDE-SECRET"), "{broad:?}");

    // The same profile with the read-only role bit denies it.
    let capped = context(&repo, PermissionProfile::FullAccess);
    let confined = run(
        capped,
        &format!("cat {}", parent.path().join("secret.txt").display()),
    )
    .await;
    assert!(confined.is_error, "{confined:?}");
    assert!(!confined.content.contains("OUTSIDE-SECRET"), "{confined:?}");
}

/// A fixed-revision review command runs in a linked-worktree snapshot whose
/// object store is self-contained. This is the combination the Reviewer
/// flagged as untested: git metadata roots (the gitdir file, its back
/// reference and the bare commondir) have to reach `confined_read_roots`
/// without opening the live worktree or a sibling commit.
#[tokio::test]
async fn a_read_only_command_on_a_review_snapshot_sees_only_that_object() {
    let repo = repo();
    let first = String::from_utf8(
        std::process::Command::new("git")
            .args(["rev-parse", "HEAD"])
            .current_dir(repo.path())
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap()
    .trim()
    .to_string();
    std::fs::write(repo.path().join("a.rs"), "fn a() { LIVE(); }\n").unwrap();
    git(repo.path(), &["add", "."]);
    git(repo.path(), &["commit", "-qm", "live"]);
    let live = String::from_utf8(
        std::process::Command::new("git")
            .args(["rev-parse", "HEAD"])
            .current_dir(repo.path())
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap()
    .trim()
    .to_string();

    let root = tempfile::tempdir().unwrap();
    let objects = root.path().join("repo.git");
    let tree = root.path().join("tree");
    let bare = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(&objects)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {out:?}");
    };
    let init = std::process::Command::new("git")
        .args(["init", "--bare", "--quiet"])
        .arg(&objects)
        .output()
        .unwrap();
    assert!(init.status.success(), "{init:?}");
    std::fs::write(
        objects.join("objects/info/alternates"),
        format!("{}\n", repo.path().join(".git/objects").display()),
    )
    .unwrap();
    bare(&["update-ref", "refs/heads/review", &first]);
    let tree_arg = tree.to_string_lossy().to_string();
    bare(&["worktree", "add", "--detach", "--quiet", &tree_arg, &first]);
    bare(&["repack", "-a", "-d", "-q"]);
    std::fs::remove_file(objects.join("objects/info/alternates")).unwrap();

    let ctx = context(&tree, PermissionProfile::FullAccess);
    let snapshot = run(ctx.clone(), "cat a.rs").await;
    assert!(!snapshot.is_error, "{snapshot:?}");
    assert!(snapshot.content.contains("fn a() {}"), "{snapshot:?}");
    assert!(!snapshot.content.contains("LIVE"), "{snapshot:?}");

    let live_path = repo.path().join("a.rs");
    let live_read = run(ctx.clone(), &format!("cat {}", live_path.display())).await;
    assert!(
        live_read.is_error,
        "the live worktree must be denied: {live_read:?}"
    );
    assert!(!live_read.content.contains("LIVE"), "{live_read:?}");

    let log = run(ctx.clone(), "git log --oneline -1").await;
    assert!(!log.is_error, "git metadata must be reachable: {log:?}");
    assert!(log.content.contains("base"), "{log:?}");

    let sibling = run(ctx, &format!("git cat-file -e {live}")).await;
    assert!(
        sibling.is_error,
        "a sibling commit must not be in the snapshot: {sibling:?}"
    );
}

/// `user-preference-read` is part of the broad sandbox base, not part of the
/// read allowlist. A read-only seat must not be able to read host preferences.
#[cfg(target_os = "macos")]
#[tokio::test]
async fn a_read_only_command_cannot_read_host_preferences() {
    let repo = repo();
    let ctx = context(repo.path(), PermissionProfile::FullAccess);
    let preferences = run(ctx, "defaults read -g").await;
    assert!(
        preferences.is_error,
        "host preferences must be outside the read allowlist: {preferences:?}"
    );
}
