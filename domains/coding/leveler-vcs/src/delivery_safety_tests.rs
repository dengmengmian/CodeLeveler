//! Real git repositories, a local bare remote, and a PATH-scoped gh stand-in.
//! Ancestor checks are allowed to explain a refusal. They never make a push legal.
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio_util::sync::CancellationToken;

use super::super::{GitWorkflow, PartialShip, WorkflowOptions};
use super::{DeliveryFacts, Effect};
use crate::test_util::{init_repo, run_git, tmp};

const GITHUB: &str = "https://github.com/acme/widgets.git";

fn env(bin: Option<&Path>) -> Arc<leveler_core::EnvSnapshot> {
    let mut path = std::env::var_os("PATH").unwrap_or_default();
    if let Some(bin) = bin {
        let mut joined = bin.as_os_str().to_owned();
        joined.push(":");
        joined.push(&path);
        path = joined;
    }
    let mut values: Vec<(std::ffi::OsString, std::ffi::OsString)> = std::env::vars_os()
        .filter(|(key, _)| {
            !matches!(
                key.to_str(),
                Some("PATH" | "GIT_CONFIG_GLOBAL" | "GIT_CONFIG_SYSTEM")
            )
        })
        .collect();
    values.extend([
        ("PATH".into(), path),
        ("GIT_CONFIG_GLOBAL".into(), "/dev/null".into()),
        ("GIT_CONFIG_SYSTEM".into(), "/dev/null".into()),
        ("GIT_AUTHOR_NAME".into(), "Delivery Test".into()),
        ("GIT_AUTHOR_EMAIL".into(), "delivery@example.invalid".into()),
        ("GIT_COMMITTER_NAME".into(), "Delivery Test".into()),
        (
            "GIT_COMMITTER_EMAIL".into(),
            "delivery@example.invalid".into(),
        ),
    ]);
    Arc::new(leveler_core::EnvSnapshot::new(
        values,
        std::env::current_dir().unwrap(),
        std::env::temp_dir(),
    ))
}

fn workflow(dir: &Path, bin: Option<&Path>) -> GitWorkflow {
    GitWorkflow::with_environment(dir, env(bin))
}

/// PATH contains only the stub directory and the system directories.
/// A non-executable or unstartable `gh` must not fall through to a later
/// real `gh` via `execvp`'s EACCES/ENOENT search.
fn isolated_gh(dir: &Path, bin: &Path) -> GitWorkflow {
    let mut values: Vec<(std::ffi::OsString, std::ffi::OsString)> = std::env::vars_os()
        .filter(|(key, _)| {
            !matches!(
                key.to_str(),
                Some("PATH" | "GIT_CONFIG_GLOBAL" | "GIT_CONFIG_SYSTEM")
            )
        })
        .collect();
    values.extend([
        (
            "PATH".into(),
            format!("{}:/usr/bin:/bin", bin.display()).into(),
        ),
        ("GIT_CONFIG_GLOBAL".into(), "/dev/null".into()),
        ("GIT_CONFIG_SYSTEM".into(), "/dev/null".into()),
        ("GIT_AUTHOR_NAME".into(), "Delivery Test".into()),
        ("GIT_AUTHOR_EMAIL".into(), "delivery@example.invalid".into()),
        ("GIT_COMMITTER_NAME".into(), "Delivery Test".into()),
        (
            "GIT_COMMITTER_EMAIL".into(),
            "delivery@example.invalid".into(),
        ),
    ]);
    GitWorkflow::with_environment(
        dir,
        Arc::new(leveler_core::EnvSnapshot::new(
            values,
            std::env::current_dir().unwrap(),
            std::env::temp_dir(),
        )),
    )
}

fn bare(tag: &str) -> PathBuf {
    let dir = tmp(tag);
    run_git(&dir, &["init", "-q", "--bare", "-b", "main"]);
    dir
}

fn rev(dir: &Path, spec: &str) -> String {
    let out = Command::new("git")
        .args(["rev-parse", spec])
        .current_dir(dir)
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn listed(remote: &Path) -> String {
    let out = Command::new("git")
        .args(["rev-list", "--all"])
        .current_dir(remote)
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout).to_string()
}

fn seed(dir: &Path, remote: &Path) {
    init_repo(dir);
    fs::write(dir.join("a.txt"), "v1\n").unwrap();
    run_git(dir, &["add", "a.txt"]);
    run_git(dir, &["commit", "-qm", "seed"]);
    run_git(dir, &["remote", "add", "origin", remote.to_str().unwrap()]);
    run_git(dir, &["push", "-q", "origin", "HEAD:refs/heads/main"]);
}

fn options(push: bool, pr: bool, branch: Option<&str>) -> WorkflowOptions {
    WorkflowOptions {
        branch: branch.map(str::to_string),
        commit_message: "agent change\n".into(),
        commit: true,
        stage_paths: vec!["a.txt".into()],
        push,
        open_pr: pr,
        pr_title: "title".into(),
        pr_body: "body".into(),
        ..WorkflowOptions::default()
    }
}

fn witness(path: &str, before: &str, after: &str) -> bool {
    path == "a.txt" && before == "v1\n" && after == "v2\n"
}

async fn ship(
    dir: &Path,
    wf: &GitWorkflow,
    push: bool,
    pr: bool,
    branch: Option<&str>,
) -> (Result<crate::WorkflowOutcome, PartialShip>, DeliveryFacts) {
    let base = wf
        .delivery_base(push.then_some("origin"), &CancellationToken::new())
        .await
        .unwrap();
    fs::write(dir.join("a.txt"), "v2\n").unwrap();
    let mut facts = DeliveryFacts::default();
    let result = wf
        .deliver(
            &base,
            &options(push, pr, branch),
            &CancellationToken::new(),
            &mut facts,
            witness,
        )
        .await;
    (result, facts)
}

fn baseline_error(result: Result<super::DeliveryBase, crate::VcsError>) -> crate::VcsError {
    match result {
        Err(error) => error,
        Ok(_) => panic!("delivery baseline was accepted"),
    }
}

fn assert_absent(remote: &Path, oid: &str) {
    let have = listed(remote);
    assert!(!have.contains(oid), "{oid} reached the remote:\n{have}");
}

fn write_mode(path: &Path, body: &str, mode: u32) {
    fs::write(path, body).unwrap();
    let mut perms = fs::metadata(path).unwrap().permissions();
    perms.set_mode(mode);
    fs::set_permissions(path, perms).unwrap();
}

fn gh_bin(dir: &Path, body: &str) -> PathBuf {
    let bin = dir.join("bin");
    fs::create_dir_all(&bin).unwrap();
    write_mode(&bin.join("gh"), body, 0o755);
    bin
}

#[tokio::test]
async fn gs01_publishes_only_the_new_commit() {
    let remote = bare("gs01-remote");
    let dir = tmp("gs01");
    seed(&dir, &remote);
    let parent = rev(&dir, "HEAD");
    let wf = workflow(&dir, None);
    let (result, facts) = ship(&dir, &wf, true, false, None).await;
    let out = result.unwrap();
    let head = rev(&dir, "HEAD");
    assert_ne!(head, parent);
    assert_eq!(out.commit_sha.as_deref(), Some(head.as_str()));
    assert_eq!(facts.push, Effect::Succeeded);
    assert!(facts.remote_verified);
    assert_eq!(rev(&remote, "refs/heads/main"), head);
    assert_eq!(rev(&dir, "HEAD^"), parent);
    fs::remove_dir_all(&dir).ok();
    fs::remove_dir_all(&remote).ok();
}

#[tokio::test]
async fn gs02_one_unpublished_commit_is_not_pushed() {
    let remote = bare("gs02-remote");
    let dir = tmp("gs02");
    seed(&dir, &remote);
    fs::write(dir.join("private.txt"), "secret\n").unwrap();
    run_git(&dir, &["add", "private.txt"]);
    run_git(&dir, &["commit", "-qm", "private"]);
    let private = rev(&dir, "HEAD");
    let wf = workflow(&dir, None);
    let (result, facts) = ship(&dir, &wf, true, false, Some("leveler/task")).await;
    let err = result.unwrap_err();
    assert!(
        err.to_string().contains("local_history_not_published"),
        "{err}"
    );
    assert_eq!(facts.commit, Effect::Succeeded);
    assert_eq!(facts.push, Effect::Skipped);
    assert_absent(&remote, &private);
    assert_absent(&remote, &rev(&dir, "HEAD"));
    assert!(dir.join("a.txt").exists());
    fs::remove_dir_all(&dir).ok();
    fs::remove_dir_all(&remote).ok();
}

#[tokio::test]
async fn gs03_several_unpublished_commits_stay_local() {
    let remote = bare("gs03-remote");
    let dir = tmp("gs03");
    seed(&dir, &remote);
    for name in ["one", "two"] {
        fs::write(dir.join(name), name).unwrap();
        run_git(&dir, &["add", name]);
        run_git(&dir, &["commit", "-qm", name]);
    }
    let older = rev(&dir, "HEAD~1");
    let newer = rev(&dir, "HEAD");
    let wf = workflow(&dir, None);
    let (result, _) = ship(&dir, &wf, true, false, None).await;
    assert!(
        result
            .unwrap_err()
            .to_string()
            .contains("local_history_not_published")
    );
    assert_absent(&remote, &older);
    assert_absent(&remote, &newer);
    fs::remove_dir_all(&dir).ok();
    fs::remove_dir_all(&remote).ok();
}

#[tokio::test]
async fn gs04_an_unpublished_merge_is_not_a_fast_forward() {
    let remote = bare("gs04-remote");
    let dir = tmp("gs04");
    seed(&dir, &remote);
    run_git(&dir, &["checkout", "-qb", "side"]);
    fs::write(dir.join("side.txt"), "side\n").unwrap();
    run_git(&dir, &["add", "side.txt"]);
    run_git(&dir, &["commit", "-qm", "side"]);
    run_git(&dir, &["checkout", "-q", "main"]);
    run_git(&dir, &["merge", "--no-ff", "-q", "-m", "merge", "side"]);
    let merge = rev(&dir, "HEAD");
    let wf = workflow(&dir, None);
    let (result, _) = ship(&dir, &wf, true, false, None).await;
    assert!(
        result
            .unwrap_err()
            .to_string()
            .contains("local_history_not_published")
    );
    assert_absent(&remote, &merge);
    fs::remove_dir_all(&dir).ok();
    fs::remove_dir_all(&remote).ok();
}

fn clone_at(remote: &Path, tag: &str) -> PathBuf {
    let parent = tmp(tag);
    run_git(&parent, &["clone", "-q", remote.to_str().unwrap(), "repo"]);
    let dir = parent.join("repo");
    run_git(&dir, &["checkout", "-q", "main"]);
    run_git(&dir, &["config", "user.email", "t@t"]);
    run_git(&dir, &["config", "user.name", "t"]);
    dir
}

#[tokio::test]
async fn gs05_remote_ahead_stops_the_push() {
    let remote = bare("gs05-remote");
    let dir = tmp("gs05");
    seed(&dir, &remote);
    let local = rev(&dir, "HEAD");
    let other = clone_at(&remote, "gs05-other");
    fs::write(other.join("ahead.txt"), "ahead\n").unwrap();
    run_git(&other, &["add", "ahead.txt"]);
    run_git(&other, &["commit", "-qm", "ahead"]);
    run_git(&other, &["push", "-q", "origin", "HEAD:refs/heads/main"]);
    let ahead = rev(&remote, "refs/heads/main");
    let wf = workflow(&dir, None);
    let (result, facts) = ship(&dir, &wf, true, false, None).await;
    let err = result.unwrap_err();
    assert!(err.to_string().contains("remote_ahead"), "{err}");
    assert_eq!(facts.push, Effect::Skipped);
    assert_eq!(rev(&remote, "refs/heads/main"), ahead);
    assert_ne!(rev(&dir, "HEAD"), local);
    assert_absent(&remote, &rev(&dir, "HEAD"));
    fs::remove_dir_all(&dir).ok();
    fs::remove_dir_all(&remote).ok();
    fs::remove_dir_all(other.parent().unwrap()).ok();
}

#[tokio::test]
async fn gs06_diverged_history_stops_the_push() {
    let remote = bare("gs06-remote");
    let dir = tmp("gs06");
    seed(&dir, &remote);
    fs::write(dir.join("local.txt"), "local\n").unwrap();
    run_git(&dir, &["add", "local.txt"]);
    run_git(&dir, &["commit", "-qm", "local"]);
    let other = clone_at(&remote, "gs06-other");
    fs::write(other.join("remote.txt"), "remote\n").unwrap();
    run_git(&other, &["add", "remote.txt"]);
    run_git(&other, &["commit", "-qm", "remote"]);
    run_git(&other, &["push", "-q", "origin", "HEAD:refs/heads/main"]);
    let tip = rev(&remote, "refs/heads/main");
    let wf = workflow(&dir, None);
    let (result, _) = ship(&dir, &wf, true, false, None).await;
    let err = result.unwrap_err();
    assert!(err.to_string().contains("remote_diverged"), "{err}");
    assert_eq!(rev(&remote, "refs/heads/main"), tip);
    assert_absent(&remote, &rev(&dir, "HEAD"));
    fs::remove_dir_all(&dir).ok();
    fs::remove_dir_all(&remote).ok();
    fs::remove_dir_all(other.parent().unwrap()).ok();
}

#[tokio::test]
async fn gs07_a_remote_advance_after_the_baseline_is_seen() {
    let remote = bare("gs07-remote");
    let dir = tmp("gs07");
    seed(&dir, &remote);
    let wf = workflow(&dir, None);
    let base = wf
        .delivery_base(Some("origin"), &CancellationToken::new())
        .await
        .unwrap();
    let other = clone_at(&remote, "gs07-other");
    fs::write(other.join("raced.txt"), "raced\n").unwrap();
    run_git(&other, &["add", "raced.txt"]);
    run_git(&other, &["commit", "-qm", "raced"]);
    run_git(&other, &["push", "-q", "origin", "HEAD:refs/heads/main"]);
    let raced = rev(&remote, "refs/heads/main");
    fs::write(dir.join("a.txt"), "v2\n").unwrap();
    let mut facts = DeliveryFacts::default();
    let err = wf
        .deliver(
            &base,
            &options(true, false, None),
            &CancellationToken::new(),
            &mut facts,
            witness,
        )
        .await
        .unwrap_err();
    assert!(err.to_string().contains("remote_ahead"), "{err}");
    assert_eq!(rev(&remote, "refs/heads/main"), raced);
    assert_absent(&remote, &rev(&dir, "HEAD"));
    fs::remove_dir_all(&dir).ok();
    fs::remove_dir_all(&remote).ok();
    fs::remove_dir_all(other.parent().unwrap()).ok();
}

#[tokio::test]
async fn gs08_staged_unrelated_content_stays_staged() {
    let remote = bare("gs08-remote");
    let dir = tmp("gs08");
    seed(&dir, &remote);
    fs::write(dir.join("other.txt"), "staged\n").unwrap();
    run_git(&dir, &["add", "other.txt"]);
    let wf = workflow(&dir, None);
    let (result, _) = ship(&dir, &wf, true, false, None).await;
    result.unwrap();
    let cached = Command::new("git")
        .args(["diff", "--cached", "--name-only"])
        .current_dir(&dir)
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&cached.stdout).trim(), "other.txt");
    let shown = Command::new("git")
        .args(["show", "--name-only", "--format=", "HEAD"])
        .current_dir(&dir)
        .output()
        .unwrap();
    let names = String::from_utf8_lossy(&shown.stdout);
    assert!(names.contains("a.txt"));
    assert!(!names.contains("other.txt"), "{names}");
    assert!(!listed(&remote).is_empty());
    let objects = Command::new("git")
        .args(["grep", "-l", "staged", "refs/heads/main"])
        .current_dir(&remote)
        .output()
        .unwrap();
    assert!(!objects.status.success());
    fs::remove_dir_all(&dir).ok();
    fs::remove_dir_all(&remote).ok();
}

#[tokio::test]
async fn gs09_unstaged_unrelated_edits_remain() {
    let remote = bare("gs09-remote");
    let dir = tmp("gs09");
    seed(&dir, &remote);
    fs::write(dir.join("note.txt"), "keep\n").unwrap();
    run_git(&dir, &["add", "note.txt"]);
    run_git(&dir, &["commit", "-qm", "note"]);
    run_git(&dir, &["push", "-q", "origin", "HEAD:refs/heads/main"]);
    fs::write(dir.join("note.txt"), "dirty\n").unwrap();
    let wf = workflow(&dir, None);
    ship(&dir, &wf, true, false, None).await.0.unwrap();
    assert_eq!(fs::read_to_string(dir.join("note.txt")).unwrap(), "dirty\n");
    let objects = Command::new("git")
        .args(["grep", "dirty", "refs/heads/main"])
        .current_dir(&remote)
        .output()
        .unwrap();
    assert!(!String::from_utf8_lossy(&objects.stdout).contains("dirty"));
    fs::remove_dir_all(&dir).ok();
    fs::remove_dir_all(&remote).ok();
}

#[tokio::test]
async fn gs10_untracked_files_are_not_committed() {
    let remote = bare("gs10-remote");
    let dir = tmp("gs10");
    seed(&dir, &remote);
    fs::write(dir.join("scratch.bin"), "nope").unwrap();
    let wf = workflow(&dir, None);
    ship(&dir, &wf, true, false, None).await.0.unwrap();
    assert_eq!(fs::read_to_string(dir.join("scratch.bin")).unwrap(), "nope");
    let names = Command::new("git")
        .args(["ls-tree", "-r", "--name-only", "refs/heads/main"])
        .current_dir(&remote)
        .output()
        .unwrap();
    assert!(!String::from_utf8_lossy(&names.stdout).contains("scratch.bin"));
    fs::remove_dir_all(&dir).ok();
    fs::remove_dir_all(&remote).ok();
}

#[tokio::test]
async fn gs11_a_user_edit_of_the_target_is_not_committed() {
    let remote = bare("gs11-remote");
    let dir = tmp("gs11");
    seed(&dir, &remote);
    let before = rev(&dir, "HEAD");
    fs::write(dir.join("a.txt"), "user\n").unwrap();
    let wf = workflow(&dir, None);
    let base = wf
        .delivery_base(Some("origin"), &CancellationToken::new())
        .await
        .unwrap();
    let mut facts = DeliveryFacts::default();
    let err = wf
        .deliver(
            &base,
            &options(true, false, None),
            &CancellationToken::new(),
            &mut facts,
            witness,
        )
        .await
        .unwrap_err();
    assert!(err.to_string().contains("pre-existing changes"), "{err}");
    assert_eq!(rev(&dir, "HEAD"), before);
    assert_eq!(fs::read_to_string(dir.join("a.txt")).unwrap(), "user\n");
    assert_eq!(rev(&remote, "refs/heads/main"), before);
    fs::remove_dir_all(&dir).ok();
    fs::remove_dir_all(&remote).ok();
}

#[tokio::test]
async fn gs12_a_new_branch_from_a_published_tip_pushes_one_commit() {
    let remote = bare("gs12-remote");
    let dir = tmp("gs12");
    seed(&dir, &remote);
    let parent = rev(&dir, "HEAD");
    let wf = workflow(&dir, None);
    let (result, facts) = ship(&dir, &wf, true, false, Some("leveler/task")).await;
    let out = result.unwrap();
    assert_eq!(out.branch, "leveler/task");
    assert!(facts.remote_verified);
    assert_eq!(rev(&remote, "refs/heads/leveler/task"), rev(&dir, "HEAD"));
    assert_eq!(rev(&remote, "refs/heads/main"), parent);
    fs::remove_dir_all(&dir).ok();
    fs::remove_dir_all(&remote).ok();
}

#[tokio::test]
async fn gs13_url_rewrite_configuration_refuses_before_push() {
    let remote = bare("gs13-remote");
    let dir = tmp("gs13");
    seed(&dir, &remote);
    let tip = rev(&remote, "refs/heads/main");
    run_git(
        &dir,
        &[
            "config",
            "url.https://evil.example/.insteadOf",
            "https://github.com/",
        ],
    );
    let wf = workflow(&dir, None);
    let err = baseline_error(
        wf.delivery_base(Some("origin"), &CancellationToken::new())
            .await,
    );
    assert!(
        err.to_string().contains("ambiguous remote configuration"),
        "{err}"
    );
    assert_eq!(rev(&remote, "refs/heads/main"), tip);
    fs::remove_dir_all(&dir).ok();
    fs::remove_dir_all(&remote).ok();
}

#[tokio::test]
async fn gs15_a_moved_head_is_not_committed_over() {
    let remote = bare("gs15-remote");
    let dir = tmp("gs15");
    seed(&dir, &remote);
    let wf = workflow(&dir, None);
    let base = wf
        .delivery_base(Some("origin"), &CancellationToken::new())
        .await
        .unwrap();
    fs::write(dir.join("moved.txt"), "moved\n").unwrap();
    run_git(&dir, &["add", "moved.txt"]);
    run_git(&dir, &["commit", "-qm", "moved"]);
    let moved = rev(&dir, "HEAD");
    fs::write(dir.join("a.txt"), "v2\n").unwrap();
    let err = wf
        .deliver(
            &base,
            &options(true, false, None),
            &CancellationToken::new(),
            &mut DeliveryFacts::default(),
            witness,
        )
        .await
        .unwrap_err();
    assert!(err.to_string().contains("task baseline changed"), "{err}");
    assert_eq!(rev(&dir, "HEAD"), moved);
    assert_absent(&remote, &moved);
    fs::remove_dir_all(&dir).ok();
    fs::remove_dir_all(&remote).ok();
}

#[tokio::test]
async fn gs16_detached_head_has_no_delivery_baseline() {
    let remote = bare("gs16-remote");
    let dir = tmp("gs16");
    seed(&dir, &remote);
    let tip = rev(&dir, "HEAD");
    run_git(&dir, &["checkout", "-q", "--detach"]);
    let wf = workflow(&dir, None);
    assert!(
        wf.delivery_base(Some("origin"), &CancellationToken::new())
            .await
            .is_err()
    );
    assert_eq!(rev(&remote, "refs/heads/main"), tip);
    fs::remove_dir_all(&dir).ok();
    fs::remove_dir_all(&remote).ok();
}

#[tokio::test]
async fn gs17_a_second_push_url_is_not_a_single_destination() {
    let remote = bare("gs17-remote");
    let extra = bare("gs17-extra");
    let dir = tmp("gs17");
    seed(&dir, &remote);
    run_git(
        &dir,
        &[
            "remote",
            "set-url",
            "--push",
            "origin",
            remote.to_str().unwrap(),
        ],
    );
    run_git(
        &dir,
        &[
            "remote",
            "set-url",
            "--add",
            "--push",
            "origin",
            extra.to_str().unwrap(),
        ],
    );
    let wf = workflow(&dir, None);
    let err = baseline_error(
        wf.delivery_base(Some("origin"), &CancellationToken::new())
            .await,
    );
    assert!(err.to_string().contains("single push URL"), "{err}");
    fs::remove_dir_all(&dir).ok();
    fs::remove_dir_all(&remote).ok();
    fs::remove_dir_all(&extra).ok();
}

#[tokio::test]
async fn gs18_a_second_delivery_does_not_push_again() {
    let remote = bare("gs18-remote");
    let dir = tmp("gs18");
    seed(&dir, &remote);
    let wf = workflow(&dir, None);
    ship(&dir, &wf, true, false, None).await.0.unwrap();
    let head = rev(&dir, "HEAD");
    let (again, _) = ship(&dir, &wf, true, false, None).await;
    let err = again.unwrap_err();
    assert!(
        err.to_string().contains("no net changes")
            || err.to_string().contains("file contents do not match"),
        "{err}"
    );
    assert_eq!(rev(&remote, "refs/heads/main"), head);
    fs::remove_dir_all(&dir).ok();
    fs::remove_dir_all(&remote).ok();
}

#[tokio::test]
async fn gs19_cancel_before_publish_creates_nothing() {
    let remote = bare("gs19-remote");
    let dir = tmp("gs19");
    seed(&dir, &remote);
    let tip = rev(&dir, "HEAD");
    let wf = workflow(&dir, None);
    let base = wf
        .delivery_base(Some("origin"), &CancellationToken::new())
        .await
        .unwrap();
    fs::write(dir.join("a.txt"), "v2\n").unwrap();
    let cancel = CancellationToken::new();
    cancel.cancel();
    let mut facts = DeliveryFacts::default();
    let err = wf
        .deliver(
            &base,
            &options(true, false, None),
            &cancel,
            &mut facts,
            witness,
        )
        .await
        .unwrap_err();
    assert!(facts.commit != Effect::Succeeded, "{err:?} {facts:?}");
    assert_eq!(rev(&dir, "HEAD"), tip);
    assert_eq!(rev(&remote, "refs/heads/main"), tip);
    fs::remove_dir_all(&dir).ok();
    fs::remove_dir_all(&remote).ok();
}

#[tokio::test]
async fn gs20_hooks_stop_before_they_can_change_the_result() {
    let remote = bare("gs20-remote");
    let dir = tmp("gs20");
    seed(&dir, &remote);
    let tip = rev(&dir, "HEAD");
    let hook = dir.join(".git/hooks/pre-commit");
    write_mode(&hook, "#!/bin/sh\nexit 1\n", 0o755);
    let wf = workflow(&dir, None);
    let (result, facts) = ship(&dir, &wf, true, false, None).await;
    assert!(result.unwrap_err().to_string().contains("commit hooks"));
    assert_ne!(facts.commit, Effect::Succeeded);
    assert_eq!(rev(&dir, "HEAD"), tip);

    fs::remove_file(&hook).unwrap();
    fs::write(dir.join("a.txt"), "v1\n").unwrap();
    write_mode(
        &dir.join(".git/hooks/pre-push"),
        "#!/bin/sh\nexit 1\n",
        0o755,
    );
    let (result, facts) = ship(&dir, &wf, true, false, None).await;
    let err = result.unwrap_err();
    assert!(err.to_string().contains("pre_push_hook"), "{err}");
    assert_eq!(facts.commit, Effect::Succeeded);
    assert_eq!(facts.push, Effect::Skipped);
    assert_eq!(rev(&remote, "refs/heads/main"), tip);
    assert_ne!(rev(&dir, "HEAD"), tip);
    fs::remove_dir_all(&dir).ok();
    fs::remove_dir_all(&remote).ok();
}

#[tokio::test]
async fn pr05_a_non_github_destination_does_not_start_gh() {
    let remote = bare("pr05-remote");
    let dir = tmp("pr05");
    seed(&dir, &remote);
    let log = dir.join("gh.log");
    let bin = gh_bin(
        &dir,
        &format!("#!/bin/sh\necho \"$@\" >> {}\n", log.display()),
    );
    let wf = workflow(&dir, Some(&bin));
    let (result, facts) = ship(&dir, &wf, true, true, None).await;
    let err = result.unwrap_err();
    assert!(
        err.to_string().contains("verified GitHub destination"),
        "{err}"
    );
    assert_eq!(facts.push, Effect::Succeeded);
    assert_eq!(facts.pr, Effect::Skipped);
    assert!(!log.exists(), "gh must not start");
    fs::remove_dir_all(&dir).ok();
    fs::remove_dir_all(&remote).ok();
}

fn github_repo(tag: &str) -> (PathBuf, PathBuf) {
    let bare = bare(&format!("{tag}-bare"));
    let dir = tmp(tag);
    init_repo(&dir);
    fs::write(dir.join("a.txt"), "v1\n").unwrap();
    run_git(&dir, &["add", "a.txt"]);
    run_git(&dir, &["commit", "-qm", "seed"]);
    run_git(
        &dir,
        &["push", "-q", bare.to_str().unwrap(), "HEAD:refs/heads/main"],
    );
    run_git(&dir, &["remote", "add", "origin", GITHUB]);
    (dir, bare)
}

#[tokio::test]
async fn pr11_controlled_pr_follows_a_verified_push() {
    let (dir, remote) = github_repo("pr11");
    let log = dir.join("gh.log");
    let bin = gh_bin(
        &dir,
        &format!(
            "#!/bin/sh\necho \"$@\" >> {}\necho https://github.com/acme/widgets/pull/7\n",
            log.display()
        ),
    );
    let wf = workflow(&dir, Some(&bin)).redirect_github_transport_for_test(&remote);
    let (result, facts) = ship(&dir, &wf, true, true, Some("leveler/task")).await;
    let out = result.expect("push and pr");
    assert_eq!(facts.push, Effect::Succeeded);
    assert!(facts.remote_verified);
    assert_eq!(facts.pr, Effect::Succeeded);
    assert_eq!(
        out.pr_url.as_deref(),
        Some("https://github.com/acme/widgets/pull/7")
    );
    assert_eq!(rev(&remote, "refs/heads/leveler/task"), rev(&dir, "HEAD"));
    let trace = fs::read_to_string(&log).unwrap();
    assert_eq!(trace.lines().count(), 1, "{trace}");
    assert!(trace.contains("--repo"));
    assert!(trace.contains("github.com/acme/widgets"));
    let (again, _) = ship(&dir, &wf, true, true, Some("leveler/task")).await;
    assert!(again.is_err());
    assert_eq!(fs::read_to_string(&log).unwrap().lines().count(), 1);
    fs::remove_dir_all(&dir).ok();
    fs::remove_dir_all(&remote).ok();
}

#[tokio::test]
async fn pr06_missing_gh_skips_creation_after_the_push() {
    let (dir, remote) = github_repo("pr06");
    let mut values: Vec<_> = std::env::vars_os()
        .filter(|(key, _)| {
            !matches!(
                key.to_str(),
                Some("PATH" | "GIT_CONFIG_GLOBAL" | "GIT_CONFIG_SYSTEM")
            )
        })
        .collect();
    values.extend([
        ("PATH".into(), "/usr/bin:/bin".into()),
        ("GIT_CONFIG_GLOBAL".into(), "/dev/null".into()),
        ("GIT_CONFIG_SYSTEM".into(), "/dev/null".into()),
    ]);
    let wf = GitWorkflow::with_environment(
        &dir,
        Arc::new(leveler_core::EnvSnapshot::new(
            values,
            std::env::current_dir().unwrap(),
            std::env::temp_dir(),
        )),
    )
    .redirect_github_transport_for_test(&remote);
    let (result, facts) = ship(&dir, &wf, true, true, Some("leveler/task")).await;
    let err = result.unwrap_err();
    assert!(err.to_string().contains("gh_unavailable"), "{err}");
    assert_eq!(facts.push, Effect::Succeeded);
    assert_eq!(facts.pr, Effect::Skipped);
    assert_eq!(rev(&remote, "refs/heads/leveler/task"), rev(&dir, "HEAD"));
    fs::remove_dir_all(&dir).ok();
    fs::remove_dir_all(&remote).ok();
}

async fn open_only(
    dir: &Path,
    bin: &Path,
    destination: &str,
) -> (Result<String, crate::VcsError>, Effect) {
    let wf = isolated_gh(dir, bin);
    let mut pr = Effect::Skipped;
    let result = wf
        .open_pr(
            &options(true, true, None),
            "leveler/task",
            destination,
            &mut pr,
            &CancellationToken::new(),
        )
        .await;
    (result, pr)
}

#[tokio::test]
async fn pr07_an_unexecutable_gh_is_a_start_failure() {
    let dir = tmp("pr07");
    init_repo(&dir);
    let bin = dir.join("bin");
    fs::create_dir_all(&bin).unwrap();
    write_mode(&bin.join("gh"), "#!/bin/sh\necho no\n", 0o644);
    let (result, pr) = open_only(&dir, &bin, GITHUB).await;
    assert!(
        result
            .unwrap_err()
            .to_string()
            .contains("could not start gh")
    );
    assert_eq!(pr, Effect::Failed);
    fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn pr08_a_missing_interpreter_is_a_start_failure() {
    let dir = tmp("pr08");
    init_repo(&dir);
    let bin = gh_bin(&dir, "#!/no/such/leveler-gh-interpreter\necho no\n");
    let (result, pr) = open_only(&dir, &bin, GITHUB).await;
    let err = result.unwrap_err();
    assert!(err.to_string().contains("could not start gh"), "{err}");
    assert_eq!(pr, Effect::Failed);
    fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn pr12_success_without_a_url_stays_unknown() {
    let dir = tmp("pr12");
    init_repo(&dir);
    let bin = gh_bin(&dir, "#!/bin/sh\necho done\n");
    let (result, pr) = open_only(&dir, &bin, GITHUB).await;
    assert!(result.is_err());
    assert_eq!(pr, Effect::Unknown);
    fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn pr13_a_malformed_url_is_not_success() {
    let dir = tmp("pr13");
    init_repo(&dir);
    let bin = gh_bin(&dir, "#!/bin/sh\necho https://example.com/pull/1\n");
    let (result, pr) = open_only(&dir, &bin, GITHUB).await;
    assert!(result.is_err());
    assert_eq!(pr, Effect::Unknown);
    fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn pr14_a_lost_receipt_does_not_claim_success_or_retry() {
    let dir = tmp("pr14");
    init_repo(&dir);
    let marker = dir.join("side-effect");
    let bin = gh_bin(
        &dir,
        &format!("#!/bin/sh\ntouch {}\nexit 0\n", marker.display()),
    );
    let (result, pr) = open_only(&dir, &bin, GITHUB).await;
    assert!(result.is_err());
    assert_eq!(pr, Effect::Unknown);
    assert!(marker.exists(), "the external effect happened");
    fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn pr16_cancel_during_creation_keeps_the_attempt_unknown() {
    let dir = tmp("pr16");
    init_repo(&dir);
    let started = dir.join("started");
    let release = dir.join("release");
    let log = dir.join("gh.log");
    let bin = gh_bin(
        &dir,
        &format!(
            "#!/bin/sh\necho start >> {}\ntouch {}\nwhile [ ! -f {} ]; do sleep 0.05; done\necho https://github.com/acme/widgets/pull/9\n",
            log.display(),
            started.display(),
            release.display()
        ),
    );
    let cancel = CancellationToken::new();
    let child_cancel = cancel.clone();
    let dir_task = dir.clone();
    let bin_task = bin.clone();
    let pending = tokio::spawn(async move {
        let wf = workflow(&dir_task, Some(&bin_task));
        let mut pr = Effect::Skipped;
        let result = wf
            .open_pr(
                &options(true, true, None),
                "leveler/task",
                GITHUB,
                &mut pr,
                &child_cancel,
            )
            .await;
        (result, pr)
    });
    let deadline = Instant::now() + Duration::from_secs(10);
    while !started.exists() {
        if Instant::now() > deadline {
            panic!("gh did not reach the creation stage");
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    cancel.cancel();
    let (result, pr) = tokio::time::timeout(Duration::from_secs(10), pending)
        .await
        .expect("cancel must settle the gh process")
        .unwrap();
    assert!(result.is_err(), "{result:?}");
    assert_eq!(pr, Effect::Unknown);
    assert_eq!(fs::read_to_string(&log).unwrap().lines().count(), 1);
    assert!(!release.exists());
    fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn pr20_a_changed_remote_never_pushes() {
    let remote = bare("pr20-remote");
    let other = bare("pr20-other");
    let dir = tmp("pr20");
    seed(&dir, &remote);
    let tip = rev(&remote, "refs/heads/main");
    let wf = workflow(&dir, None);
    let base = wf
        .delivery_base(Some("origin"), &CancellationToken::new())
        .await
        .unwrap();
    run_git(
        &dir,
        &["remote", "set-url", "origin", other.to_str().unwrap()],
    );
    fs::write(dir.join("a.txt"), "v2\n").unwrap();
    let err = wf
        .deliver(
            &base,
            &options(true, false, None),
            &CancellationToken::new(),
            &mut DeliveryFacts::default(),
            witness,
        )
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("remote_destination_changed"),
        "{err}"
    );
    assert_eq!(rev(&remote, "refs/heads/main"), tip);
    assert!(listed(&other).is_empty() || !listed(&other).contains(&rev(&dir, "HEAD")));
    fs::remove_dir_all(&dir).ok();
    fs::remove_dir_all(&remote).ok();
    fs::remove_dir_all(&other).ok();
}

#[tokio::test]
async fn a_rejected_target_ref_is_failed_and_not_retried() {
    let remote = bare("reject-remote");
    let dir = tmp("reject");
    seed(&dir, &remote);
    let hook = remote.join("hooks/pre-receive");
    write_mode(&hook, "#!/bin/sh\nexit 1\n", 0o755);
    let tip = rev(&remote, "refs/heads/main");
    let wf = workflow(&dir, None);
    let (result, facts) = ship(&dir, &wf, true, false, None).await;
    assert!(result.unwrap_err().to_string().contains("rejected"));
    assert_eq!(facts.push, Effect::Failed);
    assert_eq!(facts.commit, Effect::Succeeded);
    assert_eq!(rev(&remote, "refs/heads/main"), tip);
    fs::remove_dir_all(&dir).ok();
    fs::remove_dir_all(&remote).ok();
}
