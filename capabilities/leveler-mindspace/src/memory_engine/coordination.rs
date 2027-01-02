//! Shared process-liveness and lease-fencing primitives.
//!
//! Background work (legacy Dream consolidation and MindSpace commits) uses
//! owner tokens of the form `<pid>-<nonce>` and `(owner, expires_at)` lease
//! rows. Liveness is only used to release a lease whose owner is provably
//! gone; it never extends a lease or weakens the generation fence.

/// Whether a lease owner names a process this machine can still observe.
///
/// Production owners are `<pid>-<nonce>`; an owner that does not parse as a
/// PID (older records, tests) is treated as alive so liveness never weakens
/// the lease, it only releases one whose owner is provably gone.
pub fn owner_is_alive(owner: &str) -> bool {
    match owner
        .split('-')
        .next()
        .and_then(|pid| pid.parse::<u32>().ok())
    {
        Some(pid) => is_process_alive(pid),
        None => true,
    }
}

/// Whether the persisted lock row holds an active lease.
///
/// A lease whose holder process is gone is not active even before its wall
/// deadline: a crash must not block work for the full lease.
pub fn lease_is_active(owner: Option<&str>, expires_at: Option<i64>, now: i64) -> bool {
    match (owner, expires_at) {
        (Some(owner), Some(expires_at)) => expires_at > now && owner_is_alive(owner),
        _ => false,
    }
}

#[cfg(unix)]
pub fn is_process_alive(pid: u32) -> bool {
    use nix::errno::Errno;
    use nix::sys::signal::kill;
    use nix::unistd::Pid;

    // Signal 0 probes existence; EPERM means alive under a different UID.
    match kill(Pid::from_raw(pid as i32), None) {
        Ok(()) => true,
        Err(Errno::ESRCH) => false,
        Err(_) => true,
    }
}

#[cfg(windows)]
pub fn is_process_alive(pid: u32) -> bool {
    use windows::Win32::Foundation::{CloseHandle, WAIT_TIMEOUT};
    use windows::Win32::System::Threading::{
        OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject,
    };

    // SAFETY: OpenProcess returns Err on absence/permission failure;
    // PROCESS_SYNCHRONIZE is the minimum right needed for WaitForSingleObject.
    let Ok(handle) = (unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, pid) }) else {
        return false;
    };

    // SAFETY: handle is valid; timeout 0 means "poll, don't block."
    let wait_result = unsafe { WaitForSingleObject(handle, 0) };
    // SAFETY: handle is owned by us; close regardless of wait result.
    let _ = unsafe { CloseHandle(handle) };

    wait_result == WAIT_TIMEOUT
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn current_process_is_alive() {
        assert!(owner_is_alive(&format!("{}-nonce", std::process::id())));
    }

    #[test]
    fn dead_pid_is_not_alive() {
        // A PID that does not exist on macOS/Linux (above pid_max).
        assert!(!owner_is_alive("4000000000-nonce"));
    }

    #[test]
    fn unparseable_owner_is_conservatively_alive() {
        assert!(owner_is_alive("legacy-record"));
        assert!(owner_is_alive(""));
    }

    #[test]
    fn lease_requires_live_owner_and_unexpired_deadline() {
        let live = format!("{}-nonce", std::process::id());
        assert!(lease_is_active(Some(&live), Some(100), 99));
        assert!(!lease_is_active(Some(&live), Some(100), 100));
        assert!(!lease_is_active(Some("4000000000-nonce"), Some(100), 0));
        assert!(!lease_is_active(None, Some(100), 0));
        assert!(!lease_is_active(Some(&live), None, 0));
    }
}
