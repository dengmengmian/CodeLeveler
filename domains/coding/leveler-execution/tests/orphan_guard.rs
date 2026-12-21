//! R2-03: a foreground command's process group must be reaped when its owner
//! disappears (runtime SIGKILL / dropped driver), while a supervised background
//! runner and a handed-off background process must not be bound to the owner.
//!
//! Runs on Unix hosts without `PDEATHSIG` (macOS/BSD), where the orphan guard
//! is the cleanup boundary.

#![cfg(all(unix, not(target_os = "linux")))]

use std::path::PathBuf;
use std::time::{Duration, Instant};

use leveler_execution::command::StreamOutcome;
use leveler_execution::{CommandRunner, ProcessRequest};
use tokio_util::sync::CancellationToken;

async fn wait_group_gone(identity: leveler_execution::ProcessIdentity) -> bool {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if identity.group_gone().await {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

async fn spawn_with_grandchild(
    runner: &CommandRunner,
) -> (
    tempfile::TempDir,
    leveler_execution::ManagedProcess,
    leveler_execution::ProcessIdentity,
) {
    let root = tempfile::tempdir().unwrap();
    let marker = root.path().join("ready");
    let script = format!("sleep 60 & printf ready > {}; wait", marker.display());
    let request = ProcessRequest::new(
        "/bin/sh",
        vec!["-c".into(), script],
        PathBuf::from(root.path()),
    );
    let process = runner.spawn(&request).await.expect("spawn");
    let identity = process.identity();
    let deadline = Instant::now() + Duration::from_secs(5);
    while !marker.exists() {
        assert!(
            Instant::now() < deadline,
            "the grandchild did not start before the test dropped the owner"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    (root, process, identity)
}

#[tokio::test]
async fn an_abandoned_foreground_process_group_is_reaped() {
    let runner = CommandRunner::new();
    let (_root, process, identity) = spawn_with_grandchild(&runner).await;
    assert!(
        !identity.group_gone().await,
        "the foreground child must be running before the owner disappears"
    );

    // Dropping the driver is the same cleanup path as a runtime that vanishes
    // without disarming: the guard must see EOF and kill the process group.
    drop(process);
    assert!(
        wait_group_gone(identity).await,
        "an abandoned foreground process group must not survive its owner"
    );
}

#[tokio::test]
async fn a_supervised_background_runner_does_not_install_the_foreground_guard() {
    let runner = CommandRunner::new().without_parent_death_signal();
    let (_root, process, identity) = spawn_with_grandchild(&runner).await;
    let pgid = identity.pgid();

    // The background registry hands the process to its own owner; dropping
    // this driver must NOT be interpreted as the runtime disappearing.
    drop(process);
    tokio::time::sleep(Duration::from_millis(250)).await;
    assert!(
        !identity.group_gone().await,
        "a supervised background process must not be killed by owner drop"
    );
    nix::sys::signal::killpg(
        nix::unistd::Pid::from_raw(pgid),
        nix::sys::signal::Signal::SIGKILL,
    )
    .ok();
    assert!(
        wait_group_gone(identity).await,
        "test cleanup reaps the group"
    );
}

#[tokio::test]
async fn a_handed_off_background_process_is_disarmed_from_owner_death() {
    let root = tempfile::tempdir().unwrap();
    let marker = root.path().join("ready");
    let script = format!("sleep 60 & printf ready > {}; wait", marker.display());
    let runner = CommandRunner::new();
    let request = ProcessRequest::new(
        "/bin/sh",
        vec!["-c".into(), script],
        PathBuf::from(root.path()),
    );
    let (chunks_tx, _chunks_rx) = tokio::sync::mpsc::channel(16);
    let handoff = CancellationToken::new();
    let trigger = handoff.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(250)).await;
        trigger.cancel();
    });
    let outcome = runner
        .run_streaming_handoff(request, CancellationToken::new(), chunks_tx, handoff)
        .await;
    let StreamOutcome::HandedOff(parts) = outcome else {
        panic!("the process should have been handed off to its background owner");
    };
    let identity = parts.process.identity();
    let pgid = identity.pgid();

    // The background owner now owns the process: abandoning this driver must
    // not be read as the runtime killing its own background work.
    drop(parts);
    tokio::time::sleep(Duration::from_millis(250)).await;
    assert!(
        !identity.group_gone().await,
        "handoff must disarm the owner-death guard"
    );
    nix::sys::signal::killpg(
        nix::unistd::Pid::from_raw(pgid),
        nix::sys::signal::Signal::SIGKILL,
    )
    .ok();
    assert!(
        wait_group_gone(identity).await,
        "test cleanup reaps the group"
    );
}

#[tokio::test]
async fn a_normal_foreground_run_disarms_and_returns_its_output() {
    let root = tempfile::tempdir().unwrap();
    let runner = CommandRunner::new();
    let request = ProcessRequest::new(
        "/bin/sh",
        vec!["-c".into(), "printf ok".into()],
        PathBuf::from(root.path()),
    );
    let output = runner
        .run(request, CancellationToken::new())
        .await
        .expect("normal run completes");
    assert_eq!(output.exit_code, Some(0));
    assert_eq!(output.stdout, "ok");

    // A second, unrelated group started right after the completed run must
    // never be signalled by the finished run's guard.
    use std::os::unix::process::CommandExt as _;
    let mut unrelated = std::process::Command::new("/bin/sh")
        .args(["-c", "sleep 60"])
        .process_group(0)
        .spawn()
        .expect("unrelated child");
    let deadline = Instant::now() + Duration::from_millis(300);
    while Instant::now() < deadline {
        let probe = unrelated.try_wait().expect("try_wait");
        assert!(
            probe.is_none(),
            "the finished foreground run's guard must not signal an unrelated group"
        );
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    let _ = unrelated.kill();
    let _ = unrelated.wait();
}
