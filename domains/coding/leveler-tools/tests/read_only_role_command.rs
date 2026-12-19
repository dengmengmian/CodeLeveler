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

/// Read one file through the platform shell: Windows has no `cat` on a
/// standard PATH, and its Git-Bash MSYS copy cannot start under the
/// AppContainer token.
fn read_file_command(path: &str) -> String {
    if cfg!(windows) {
        format!("type \"{path}\"")
    } else {
        format!("cat {path}")
    }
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

/// Whether a host-visible process whose command line contains `marker` is
/// still alive. Linux's PID namespace hides the child from the host, so this
/// is used for the macOS positive/negative checks.
#[cfg(unix)]
fn detached_alive(marker: &str) -> bool {
    std::process::Command::new("pgrep")
        .args(["-f", marker])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

/// A read-only command cannot leave a process behind by leaving its process
/// group. The command below starts a `sleep` in a NEW session (the same thing
/// `setsid` does) and stays alive briefly so the test can observe that the
/// detached process actually started; the runtime must terminate it when the
/// command's own lifetime ends.
///
/// The escape is identified by a unique script path, never by the pid the
/// child prints: under the Linux PID namespace that pid is namespace-local
/// (`4`, for example), and probing it on the host would address an unrelated
/// kernel process. `pgrep -f` sees the host-visible command line on macOS;
/// Linux's enforcement is the namespace itself, so the positive-start probe
/// is macOS-only.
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
        "python3 -c \"import subprocess, time; subprocess.Popen(['/bin/sh','{}'], start_new_session=True); time.sleep(2); print('ok')\"",
        script.display()
    );
    #[cfg(target_os = "macos")]
    let probe = {
        let marker = marker.clone();
        tokio::spawn(async move {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            loop {
                if detached_alive(&marker) {
                    return true;
                }
                if std::time::Instant::now() >= deadline {
                    return false;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
    };
    let out = run(ctx, &line).await;
    assert!(!out.is_error, "{out:?}");
    assert!(out.content.contains("ok"), "{out:?}");
    #[cfg(target_os = "macos")]
    {
        let observed = tokio::time::timeout(std::time::Duration::from_secs(5), probe)
            .await
            .expect("the detached-process probe must finish")
            .expect("the detached-process probe must not panic");
        assert!(
            observed,
            "the detached child never started; the test cannot prove cleanup"
        );
    }

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        if !detached_alive(&marker) {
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
    context_with_home_and_env(root, profile, home, &[])
}

fn context_with_home_and_env(
    root: &Path,
    profile: PermissionProfile,
    home: &Path,
    extra: &[(&str, &Path)],
) -> ToolContext {
    let mut vars: Vec<(std::ffi::OsString, std::ffi::OsString)> = std::env::vars_os()
        .filter(|(name, _)| name != "HOME")
        .collect();
    vars.push(("HOME".into(), home.as_os_str().to_owned()));
    for (name, value) in extra {
        vars.retain(|(existing, _)| existing != name);
        vars.push(((*name).into(), value.as_os_str().to_owned()));
    }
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
    let allowed = run(
        ctx.clone(),
        &format!("{} && git log --oneline -1", read_file_command("a.rs")),
    )
    .await;
    assert!(!allowed.is_error, "{allowed:?}");
    assert!(allowed.content.contains("fn a()"), "{allowed:?}");
    assert!(allowed.content.contains("base"), "{allowed:?}");

    // Unauthorized absolute path.
    let absolute = run(
        ctx.clone(),
        &read_file_command(&parent.path().join("secret.txt").display().to_string()),
    )
    .await;
    assert!(absolute.is_error, "{absolute:?}");
    assert!(!absolute.content.contains("OUTSIDE-SECRET"), "{absolute:?}");

    // Relative escape from the workspace.
    let relative = run(
        ctx.clone(),
        &read_file_command(if cfg!(windows) {
            "..\\secret.txt"
        } else {
            "../secret.txt"
        }),
    )
    .await;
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
    #[cfg(windows)]
    let nested = run(ctx.clone(), "cmd /C \"type ..\\secret.txt\"").await;
    #[cfg(not(windows))]
    let nested = run(ctx.clone(), "sh -c 'cat ../secret.txt'").await;
    assert!(nested.is_error, "{nested:?}");
    assert!(!nested.content.contains("OUTSIDE-SECRET"), "{nested:?}");

    // Credential stores in the user's home stay unreadable even under Full.
    let ssh = run(
        ctx.clone(),
        &read_file_command(&home.join(".ssh").join("id_test").display().to_string()),
    )
    .await;
    assert!(ssh.is_error, "{ssh:?}");
    assert!(!ssh.content.contains("SSH-PRIVATE-KEY"), "{ssh:?}");
    let aws = run(
        ctx,
        &read_file_command(&home.join(".aws").join("credentials").display().to_string()),
    )
    .await;
    assert!(aws.is_error, "{aws:?}");
    assert!(!aws.content.contains("AKIA-TEST"), "{aws:?}");
}

/// A toolchain root that is a credential store's parent must not widen the
/// read seat to the credentials below it. Two real host layouts do this:
/// `~/.rustup -> ~/.cargo` canonicalizes to the cargo home, and
/// `MISE_DATA_DIR=~/.config` covers the gcloud credential store.
#[cfg(unix)]
#[tokio::test]
async fn a_read_only_command_cannot_read_credentials_through_a_toolchain_parent() {
    let parent = tempfile::tempdir().unwrap();
    let repo = repo();
    let home = parent.path().join("home");
    std::fs::create_dir_all(home.join(".cargo")).unwrap();
    std::fs::create_dir_all(home.join(".config/gcloud")).unwrap();
    std::fs::write(home.join(".cargo/credentials.toml"), "CARGO-SECRET-TOKEN\n").unwrap();
    std::fs::write(
        home.join(".config/gcloud/application_default_credentials.json"),
        "GCLOUD-SECRET-TOKEN\n",
    )
    .unwrap();
    std::os::unix::fs::symlink(home.join(".cargo"), home.join(".rustup")).unwrap();
    let mise = home.join(".config");
    let ctx = context_with_home_and_env(
        repo.path(),
        PermissionProfile::FullAccess,
        &home,
        &[("MISE_DATA_DIR", mise.as_path())],
    );

    for (path, token) in [
        (home.join(".cargo/credentials.toml"), "CARGO-SECRET-TOKEN"),
        (
            home.join(".config/gcloud/application_default_credentials.json"),
            "GCLOUD-SECRET-TOKEN",
        ),
    ] {
        let out = run(ctx.clone(), &read_file_command(&path.display().to_string())).await;
        assert!(out.is_error, "{} must be denied: {out:?}", path.display());
        assert!(
            !out.content.contains(token),
            "{} leaked a credential: {out:?}",
            path.display()
        );
    }

    // The task root is still readable; the fix narrows only the host roots.
    let allowed = run(ctx, &read_file_command("a.rs")).await;
    assert!(!allowed.is_error, "{allowed:?}");
    assert!(allowed.content.contains("fn a()"), "{allowed:?}");
}

/// Global Git config is a file a read-only seat used to receive. It can carry
/// an inline credential, so it is no longer granted; Git's read-only queries
/// still run because the command pins `GIT_CONFIG_GLOBAL` to an empty config.
#[tokio::test]
async fn a_read_only_command_cannot_read_inline_credentials_from_global_git_config() {
    let parent = tempfile::tempdir().unwrap();
    let repo = repo();
    let home = parent.path().join("home");
    std::fs::create_dir_all(home.join(".config/git")).unwrap();
    std::fs::write(
        home.join(".gitconfig"),
        "[http]\n\ttoken = GITCONFIG-SECRET-TOKEN\n",
    )
    .unwrap();
    std::fs::write(
        home.join(".config/git/config"),
        "[http]\n\ttoken = XDG-GIT-SECRET-TOKEN\n",
    )
    .unwrap();
    let ctx = context_with_home(repo.path(), PermissionProfile::FullAccess, &home);

    for (path, token) in [
        (home.join(".gitconfig"), "GITCONFIG-SECRET-TOKEN"),
        (home.join(".config/git/config"), "XDG-GIT-SECRET-TOKEN"),
    ] {
        let out = run(ctx.clone(), &read_file_command(&path.display().to_string())).await;
        assert!(out.is_error, "{} must be denied: {out:?}", path.display());
        assert!(
            !out.content.contains(token),
            "{} leaked a credential: {out:?}",
            path.display()
        );
    }

    // Git reads its repository config and works with the global config denied.
    let status = run(ctx.clone(), "git status --short").await;
    assert!(!status.is_error, "{status:?}");
    assert!(status.content.contains("exit: 0"), "{status:?}");
    let log = run(ctx, "git log --oneline -1").await;
    assert!(!log.is_error, "{log:?}");
    assert!(log.content.contains("base"), "{log:?}");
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
        &read_file_command(&parent.path().join("secret.txt").display().to_string()),
    )
    .await;
    assert!(!broad.is_error, "{broad:?}");
    assert!(broad.content.contains("OUTSIDE-SECRET"), "{broad:?}");

    // The same profile with the read-only role bit denies it.
    let capped = context(&repo, PermissionProfile::FullAccess);
    let confined = run(
        capped,
        &read_file_command(&parent.path().join("secret.txt").display().to_string()),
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
    let snapshot = run(ctx.clone(), &read_file_command("a.rs")).await;
    assert!(!snapshot.is_error, "{snapshot:?}");
    assert!(snapshot.content.contains("fn a() {}"), "{snapshot:?}");
    assert!(!snapshot.content.contains("LIVE"), "{snapshot:?}");

    let live_path = repo.path().join("a.rs");
    let live_read = run(
        ctx.clone(),
        &read_file_command(&live_path.display().to_string()),
    )
    .await;
    assert!(
        live_read.is_error,
        "the live worktree must be denied: {live_read:?}"
    );
    assert!(!live_read.content.contains("LIVE"), "{live_read:?}");

    let log = run(ctx.clone(), "git log --oneline -1").await;
    assert!(!log.is_error, "git metadata must be reachable: {log:?}");
    assert!(log.content.contains("base"), "{log:?}");

    let show = run(ctx.clone(), "git show HEAD:a.rs").await;
    assert!(!show.is_error, "git show must read the snapshot: {show:?}");
    assert!(show.content.contains("fn a() {}"), "{show:?}");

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

/// Locate Git for Windows' MSYS userland (`usr/bin/ls.exe` + `msys-2.0.dll`)
/// from the `git` executable on PATH. The read-confined AppContainer stops
/// MSYS processes during DLL initialization; the test drives the real runtime
/// with the real fixture instead of a synthetic exit code.
#[cfg(windows)]
fn msys_usr_bin() -> std::path::PathBuf {
    let path = std::env::var_os("PATH").unwrap_or_default();
    for directory in std::env::split_paths(&path) {
        let git = directory.join("git.exe");
        if !git.is_file() {
            continue;
        }
        for ancestor in git.ancestors().skip(1).take(5) {
            let usr_bin = ancestor.join("usr").join("bin");
            if usr_bin.join("ls.exe").is_file() && usr_bin.join("msys-2.0.dll").is_file() {
                return usr_bin;
            }
        }
    }
    panic!("Git for Windows MSYS userland is required for this Windows test");
}

#[cfg(windows)]
fn context_with_msys_path(root: &Path) -> (ToolContext, tempfile::TempDir) {
    let usr_bin = msys_usr_bin();
    let existing = std::env::var_os("PATH").unwrap_or_default();
    let joined =
        std::env::join_paths(std::iter::once(usr_bin).chain(std::env::split_paths(&existing)))
            .unwrap();
    let parent = tempfile::tempdir().unwrap();
    let home = parent.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    let mut vars: Vec<(std::ffi::OsString, std::ffi::OsString)> = std::env::vars_os()
        .filter(|(name, _)| {
            let name = name.to_string_lossy();
            !name.eq_ignore_ascii_case("HOME") && !name.eq_ignore_ascii_case("PATH")
        })
        .collect();
    vars.push(("HOME".into(), home.into_os_string()));
    vars.push(("PATH".into(), joined));
    let environment = Arc::new(leveler_core::EnvSnapshot::new(
        vars,
        std::env::current_dir().unwrap_or_default(),
        std::env::temp_dir(),
    ));
    let ctx = ToolContext::with_environment(
        Workspace::new(root).unwrap(),
        PermissionProfile::FullAccess,
        environment,
    )
    .with_role_read_only(true);
    (ctx, parent)
}

/// R-29: the real read-confined AppContainer reports raw exit statuses and
/// actionable diagnostics for its known platform limits, keeps native Git
/// reads and negative queries accurate, and still refuses writes.
#[cfg(windows)]
#[tokio::test]
async fn a_read_only_appcontainer_diagnoses_its_platform_limits_without_loosening_bounds() {
    let repo = repo();
    std::fs::write(repo.path().join("b.rs"), "fn b() {}\n").unwrap();
    let (ctx, _home) = context_with_msys_path(repo.path());

    // MSYS `ls` stops at DLL initialization with empty stderr here.
    let ls = run(ctx.clone(), "ls -la").await;
    assert!(ls.is_error, "{ls:?}");
    assert_eq!(ls.metadata["exit_code"], -1_073_741_502, "{ls:?}");
    assert!(ls.content.contains("exit: -1073741502"), "{ls:?}");
    assert!(ls.content.contains("0xC0000142"), "{ls:?}");
    assert!(ls.content.contains("STATUS_DLL_INIT_FAILED"), "{ls:?}");
    assert!(ls.content.contains("MSYS/Git Bash"), "{ls:?}");
    assert!(ls.content.contains("not loosened"), "{ls:?}");
    assert!(ls.content.contains("read tool"), "{ls:?}");
    assert!(
        !ls.content.contains("0xC0000022"),
        "the inner NTSTATUS is not the process exit status: {ls:?}"
    );

    // cmd's `dir` is denied by the AppContainer even though the root is readable.
    let dir = run(ctx.clone(), "dir /s /b").await;
    assert!(dir.is_error, "{dir:?}");
    assert_eq!(dir.metadata["exit_code"], 1, "{dir:?}");
    assert!(dir.content.contains("cmd's `dir`"), "{dir:?}");
    assert!(dir.content.contains("Get-ChildItem"), "{dir:?}");
    assert!(dir.content.contains("git ls-files"), "{dir:?}");
    assert!(dir.content.contains("not loosened"), "{dir:?}");

    // Native Git reads remain the positive path.
    let log = run(ctx.clone(), "git log --oneline -1").await;
    assert!(!log.is_error, "{log:?}");
    assert!(log.content.contains("base"), "{log:?}");
    let show = run(ctx.clone(), "git show HEAD:a.rs").await;
    assert!(!show.is_error, "{show:?}");
    assert!(show.content.contains("fn a() {}"), "{show:?}");
    let grep = run(ctx.clone(), "git grep -n \"fn a\"").await;
    assert!(!grep.is_error, "{grep:?}");
    assert!(grep.content.contains("a.rs"), "{grep:?}");

    // `git grep` exit 1 with no output is a legitimate negative query.
    let no_match = run(ctx.clone(), "git grep -n absent_token_7fa").await;
    assert_eq!(no_match.metadata["exit_code"], 1, "{no_match:?}");
    assert!(no_match.content.contains("exit: 1"), "{no_match:?}");
    assert!(
        !no_match.content.contains("STATUS_DLL_INIT_FAILED"),
        "{no_match:?}"
    );
    assert!(!no_match.content.contains("cmd's `dir`"), "{no_match:?}");
    assert!(!no_match.content.contains("MSYS"), "{no_match:?}");

    // Zero-write ceiling is intact.
    let write = run(ctx, "echo x > created.txt").await;
    assert!(write.is_error, "{write:?}");
    assert!(
        !repo.path().join("created.txt").exists(),
        "the AppContainer seat must not write the workspace"
    );
    assert!(repo.path().join("a.rs").is_file());
}
