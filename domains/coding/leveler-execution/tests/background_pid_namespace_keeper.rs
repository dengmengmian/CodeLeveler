//! Linux PID-namespace background keeper contract (R3 fix regression).
//!
//! Bubblewrap's `--unshare-pid` init dies with its launcher, which used to
//! kill descendants the launcher left behind. The background wrapper keeps
//! the namespace alive and reports the launcher's own exit. These tests run
//! the real confined `BackgroundTaskRegistry` path with `bwrap` and verify
//! launcher exit, descendant lifetime, terminal codes, cancellation, detached
//! descendant cleanup, and PTY background ownership.

#![cfg(target_os = "linux")]

use std::ffi::OsString;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use leveler_core::EnvSnapshot;
use leveler_execution::command::PtySize;
use leveler_execution::{
    BackgroundTaskRegistry, BackgroundTaskSnapshot, BackgroundTaskStatus, ProcessRequest,
    WriteScope,
};

fn host_env() -> Arc<EnvSnapshot> {
    Arc::new(EnvSnapshot::new(
        std::env::vars_os(),
        std::env::current_dir().unwrap_or_default(),
        std::env::temp_dir(),
    ))
}

fn registry() -> BackgroundTaskRegistry {
    BackgroundTaskRegistry::with_environment(host_env())
}

fn bwrap_usable() -> bool {
    std::process::Command::new("bwrap")
        .args(["--version"])
        .status()
        .is_ok_and(|status| status.success())
}

fn workspace() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().expect("tempdir");
    let ws = std::fs::canonicalize(dir.path()).expect("canonical workspace");
    (dir, ws)
}

fn confined_request(ws: &Path, script: String) -> ProcessRequest {
    let mut req = ProcessRequest::new("/bin/sh", vec!["-c".into(), script], ws.to_path_buf());
    req.write_scope = WriteScope::Workspace {
        root: ws.to_path_buf(),
    };
    req
}

fn heartbeat_script(marker: &Path) -> String {
    format!(
        "sh -c 'while :; do printf x >> \"{}\"; sleep 0.1; done' &",
        marker.display()
    )
}

async fn wait_for<F>(mut predicate: F, timeout: Duration, description: &str)
where
    F: FnMut() -> bool,
{
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if predicate() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("timed out waiting for {description}");
}

async fn wait_for_snapshot<F>(
    reg: &BackgroundTaskRegistry,
    id: &str,
    mut predicate: F,
    timeout: Duration,
    description: &str,
) -> BackgroundTaskSnapshot
where
    F: FnMut(&BackgroundTaskSnapshot) -> bool,
{
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(snapshot) = reg.get(id).await
            && predicate(&snapshot)
        {
            return snapshot;
        }
        if Instant::now() >= deadline {
            panic!(
                "timed out waiting for {description}; last snapshot: {:?}",
                reg.get(id).await
            );
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

async fn wait_terminal(
    reg: &BackgroundTaskRegistry,
    id: &str,
    timeout: Duration,
) -> BackgroundTaskSnapshot {
    wait_for_snapshot(
        reg,
        id,
        |snapshot| snapshot.status.is_terminal(),
        timeout,
        "terminal background task",
    )
    .await
}

fn is_active(status: BackgroundTaskStatus) -> bool {
    matches!(
        status,
        BackgroundTaskStatus::Running | BackgroundTaskStatus::Killing
    )
}

fn heartbeat_len(path: &Path) -> u64 {
    std::fs::metadata(path).map(|meta| meta.len()).unwrap_or(0)
}

fn processes_containing(marker: &str) -> Vec<u32> {
    let needle = marker.as_bytes();
    let mut found = Vec::new();
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return found;
    };
    for entry in entries.flatten() {
        let Some(name) = entry.file_name().to_str().map(str::to_string) else {
            continue;
        };
        let Ok(pid) = name.parse::<u32>() else {
            continue;
        };
        let Ok(cmdline) = std::fs::read(entry.path().join("cmdline")) else {
            continue;
        };
        if cmdline.split(|byte| *byte == 0).any(|arg| {
            let arg = OsString::from(std::ffi::OsStr::from_bytes(arg));
            let arg = arg.to_string_lossy();
            arg.contains(marker)
        }) || (needle.len() > 8 && cmdline.windows(needle.len()).any(|window| window == needle))
        {
            found.push(pid);
        }
    }
    found
}

async fn assert_heartbeat_stopped_and_no_processes(marker: &Path) {
    let marker_text = marker.display().to_string();
    let before = heartbeat_len(marker);
    tokio::time::sleep(Duration::from_millis(450)).await;
    let after = heartbeat_len(marker);
    assert_eq!(
        before, after,
        "descendant heartbeat must stop after task termination"
    );
    wait_for(
        || processes_containing(&marker_text).is_empty(),
        Duration::from_secs(3),
        "descendant processes to leave /proc",
    )
    .await;
}

#[tokio::test]
async fn normal_launcher_exit_keeps_descendants_running_until_cancel() {
    assert!(
        bwrap_usable(),
        "bubblewrap is required for the keeper contract"
    );
    let (_dir, ws) = workspace();
    let marker = ws.join("heartbeat-normal.log");
    let script = format!("{} exit 0", heartbeat_script(&marker));
    let reg = registry();
    let id = reg
        .spawn(confined_request(&ws, script), None)
        .await
        .expect("spawn confined task");

    wait_for(
        || heartbeat_len(&marker) >= 2,
        Duration::from_secs(5),
        "descendant heartbeat",
    )
    .await;
    // The launcher's own zero report is recorded early while the task stays
    // active for the descendant it left behind.
    let mid = wait_for_snapshot(
        &reg,
        &id,
        |snapshot| snapshot.exit_code == Some(0) && is_active(snapshot.status),
        Duration::from_secs(5),
        "launcher exit reported while task is still active",
    )
    .await;
    assert_eq!(mid.status, BackgroundTaskStatus::Running);
    assert_eq!(mid.exit_code, Some(0));
    assert_eq!(reg.alive_count().await, 1);

    // A zero exit without a terminal waiter result must not finish the task
    // with the descendant still alive.
    let waited = reg
        .wait(&id, Some(Duration::from_millis(200)), &Default::default())
        .await
        .expect("wait snapshot");
    assert_eq!(waited.status, BackgroundTaskStatus::Running);
    assert_eq!(waited.exit_code, Some(0));
    let grown = heartbeat_len(&marker);
    wait_for(
        || heartbeat_len(&marker) > grown,
        Duration::from_secs(2),
        "descendant hb to grow while task running",
    )
    .await;

    reg.kill(&id).await.expect("cancel task");
    let final_snapshot = wait_terminal(&reg, &id, Duration::from_secs(5)).await;
    assert_eq!(final_snapshot.status, BackgroundTaskStatus::Killed);
    assert_eq!(final_snapshot.exit_code, Some(0));
    assert_eq!(reg.alive_count().await, 0);
    assert_heartbeat_stopped_and_no_processes(&marker).await;
}

#[tokio::test]
async fn abnormal_launcher_exit_reports_failure_and_stays_stoppable() {
    assert!(
        bwrap_usable(),
        "bubblewrap is required for the keeper contract"
    );
    let (_dir, ws) = workspace();
    let marker = ws.join("heartbeat-failed.log");
    let script = format!("{} exit 7", heartbeat_script(&marker));
    let reg = registry();
    let id = reg
        .spawn(confined_request(&ws, script), None)
        .await
        .expect("spawn confined task");

    wait_for(
        || heartbeat_len(&marker) >= 2,
        Duration::from_secs(5),
        "descendant heartbeat",
    )
    .await;
    let failed = wait_for_snapshot(
        &reg,
        &id,
        |snapshot| {
            snapshot.status == BackgroundTaskStatus::Running && snapshot.exit_code == Some(7)
        },
        Duration::from_secs(5),
        "launcher failure report with live descendant",
    )
    .await;
    assert!(failed.command_already_failed());
    assert_eq!(reg.alive_count().await, 1);

    let wait_started = Instant::now();
    let waited = reg
        .wait(&id, Some(Duration::from_secs(3)), &Default::default())
        .await
        .expect("wait snapshot");
    assert!(
        wait_started.elapsed() < Duration::from_secs(2),
        "a failed launcher must wake waiters without waiting for a live descendant"
    );
    assert_eq!(waited.status, BackgroundTaskStatus::Running);
    assert_eq!(waited.exit_code, Some(7));
    assert!(waited.command_already_failed());

    // The failed exit code is preserved, while the task is still running for
    // its descendant and cancellable as a whole.
    let grown = heartbeat_len(&marker);
    wait_for(
        || heartbeat_len(&marker) > grown,
        Duration::from_secs(2),
        "descendant hb to grow",
    )
    .await;
    reg.kill(&id).await.expect("cancel task");
    let final_snapshot = wait_terminal(&reg, &id, Duration::from_secs(5)).await;
    assert_eq!(final_snapshot.status, BackgroundTaskStatus::Killed);
    assert_eq!(final_snapshot.exit_code, Some(7));
    assert_eq!(reg.alive_count().await, 0);
    assert_heartbeat_stopped_and_no_processes(&marker).await;
}

#[tokio::test]
async fn cancel_reaps_descendant_that_left_the_process_group() {
    assert!(
        bwrap_usable(),
        "bubblewrap is required for the keeper contract"
    );
    let (_dir, ws) = workspace();
    let marker = ws.join("heartbeat-setsid.log");
    let script = format!(
        "setsid /bin/sh -c 'while :; do printf x >> \"{}\"; sleep 0.1; done' & exit 0",
        marker.display()
    );
    let reg = registry();
    let id = reg
        .spawn(confined_request(&ws, script), None)
        .await
        .expect("spawn confined task");

    wait_for(
        || heartbeat_len(&marker) >= 2,
        Duration::from_secs(5),
        "setsid descendant heartbeat",
    )
    .await;
    let mid = reg.get(&id).await.expect("running task");
    assert!(
        is_active(mid.status),
        "a descendant in a new session still keeps the namespace task alive"
    );

    reg.kill(&id).await.expect("cancel task");
    let final_snapshot = wait_terminal(&reg, &id, Duration::from_secs(5)).await;
    assert_eq!(final_snapshot.status, BackgroundTaskStatus::Killed);
    assert_eq!(reg.alive_count().await, 0);
    assert_heartbeat_stopped_and_no_processes(&marker).await;
}

#[tokio::test]
async fn descendant_natural_exit_finishes_task_with_launcher_code() {
    assert!(
        bwrap_usable(),
        "bubblewrap is required for the keeper contract"
    );
    let (_dir, ws) = workspace();
    let done = ws.join("descendant-done.txt");
    let script = format!(
        "/bin/sh -c 'sleep 0.8; printf done > \"{}\"; exit 0' & exit 0",
        done.display()
    );
    let reg = registry();
    let id = reg
        .spawn(confined_request(&ws, script), None)
        .await
        .expect("spawn confined task");

    let mid = wait_for_snapshot(
        &reg,
        &id,
        |snapshot| snapshot.exit_code == Some(0) && is_active(snapshot.status),
        Duration::from_secs(5),
        "launcher exit while descendant lives",
    )
    .await;
    assert!(is_active(mid.status));
    assert!(!done.exists());

    let final_snapshot = wait_terminal(&reg, &id, Duration::from_secs(5)).await;
    assert_eq!(final_snapshot.status, BackgroundTaskStatus::Exited);
    assert_eq!(final_snapshot.exit_code, Some(0));
    assert_eq!(reg.alive_count().await, 0);
    assert_eq!(std::fs::read_to_string(&done).unwrap(), "done");
}

#[tokio::test]
async fn pty_background_task_attaches_a_terminal_and_cancels_cleanly() {
    let (_dir, ws) = workspace();
    let marker = ws.join("heartbeat-pty.log");
    let script = format!(
        "test -t 0 && test -t 1 || exit 9; while :; do printf x >> \"{}\"; sleep 0.1; done",
        marker.display()
    );
    let mut req = ProcessRequest::new("/bin/sh", vec!["-c".into(), script], ws.clone());
    req.unrestricted_execution = true;
    req.pty = Some(PtySize { cols: 80, rows: 24 });
    let reg = registry();
    let id = reg
        .spawn_owned(req, None, Some("pty-owner"))
        .await
        .expect("spawn PTY background task");

    wait_for(
        || heartbeat_len(&marker) >= 2,
        Duration::from_secs(5),
        "PTY task heartbeat (proves the child sees a real terminal)",
    )
    .await;
    let snapshot = reg.get(&id).await.expect("running PTY task");
    assert_eq!(snapshot.status, BackgroundTaskStatus::Running);
    assert_eq!(snapshot.owner_scope.as_deref(), Some("pty-owner"));

    reg.terminal_write(&id, "pty-owner", b"\n".to_vec())
        .await
        .expect("PTY input write");
    let observed = reg
        .terminal_observe(&id, "pty-owner", 0, 4096)
        .await
        .expect("PTY observe");
    assert_eq!(observed.cols, 80);
    assert_eq!(observed.rows, 24);

    reg.kill_owned(&id, "pty-owner")
        .await
        .expect("cancel PTY task");
    let final_snapshot = wait_terminal(&reg, &id, Duration::from_secs(5)).await;
    assert_eq!(final_snapshot.status, BackgroundTaskStatus::Killed);
    assert_eq!(reg.alive_count().await, 0);
    assert_heartbeat_stopped_and_no_processes(&marker).await;
}
