//! Crash-orphan cleanup for an owned foreground process group.
//!
//! Unix hosts without `PDEATHSIG` (macOS/BSD) reparent a child to launchd when
//! its owning runtime is killed; a plain `killpg` in a destructor never runs on
//! SIGKILL. The guard is a tiny `/bin/sh` process that holds the read end of a
//! pipe whose write end lives in the owning process for exactly the foreground
//! lifetime. Normal completion writes one disarming byte and closes the pipe;
//! EOF without that byte means the owner died, so the guard kills the group.

#[cfg(unix)]
pub(crate) struct OrphanGuard {
    child: std::process::Child,
    disarmed: bool,
}

/// Start the guard for `pgid`. Failure means no cleanup boundary could be
/// established, so the caller must not let the command run.
#[cfg(unix)]
pub(crate) fn spawn_orphan_guard(pgid: i32) -> Result<OrphanGuard, String> {
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};

    if pgid <= 0 {
        return Err("invalid process group for orphan cleanup".to_string());
    }
    let mut command = Command::new("/bin/sh");
    command
        .arg("-c")
        // `read` succeeds only when the disarming byte arrived before EOF.
        .arg("if read -r _; then exit 0; fi; /bin/kill -KILL -- \"$1\" 2>/dev/null; exit 0")
        .arg("leveler-orphan-guard")
        .arg(format!("-{pgid}"))
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        // The guard needs no environment; clearing it keeps provider keys and
        // other host secrets out of a process that only forwards a signal.
        .env_clear();
    // The guard must not die with a signal sent to the runtime's own process
    // group; its whole purpose is to survive that group.
    command.process_group(0);
    let child = command
        .spawn()
        .map_err(|error| format!("无法建立命令的孤儿进程清理守卫: {error}"))?;
    Ok(OrphanGuard {
        child,
        disarmed: false,
    })
}

#[cfg(unix)]
impl OrphanGuard {
    /// Normal completion: tell the guard the child is already gone, then reap
    /// it. No signal is sent on the way out.
    pub(crate) fn disarm(mut self) {
        if let Some(mut stdin) = self.child.stdin.take() {
            use std::io::Write as _;
            let _ = stdin.write_all(b"D\n");
        }
        let _ = self.child.wait();
        self.disarmed = true;
    }
}

#[cfg(unix)]
impl Drop for OrphanGuard {
    fn drop(&mut self) {
        if self.disarmed {
            return;
        }
        // Closing the pipe is the fail-safe: a panicking/aborted worker still
        // ends the process group it started.
        drop(self.child.stdin.take());
        let _ = self.child.wait();
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn the_orphan_guard_kills_the_group_only_when_the_owner_disappears() {
        use std::os::unix::process::CommandExt;

        let spawn = || {
            std::process::Command::new("sleep")
                .arg("30")
                .process_group(0)
                .spawn()
                .expect("spawn the guarded child")
        };

        // A normal completion disarms: the guard must not signal a group that
        // finished on its own.
        let mut finished = spawn();
        let guard = spawn_orphan_guard(finished.id() as i32).unwrap();
        guard.disarm();
        assert!(
            finished.try_wait().unwrap().is_none(),
            "disarm must not kill a finished command's group"
        );
        let _ = finished.kill();
        let _ = finished.wait();

        // An owner crash closes the pipe without the disarming byte. The
        // guard's one job is to end the child's process group.
        let mut orphaned = spawn();
        let mut guard = spawn_orphan_guard(orphaned.id() as i32).unwrap();
        drop(guard.child.stdin.take());
        let _ = guard.child.wait();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            if orphaned.try_wait().unwrap().is_some() {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "the guard did not terminate the orphaned process group"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }
}
