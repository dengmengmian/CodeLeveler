//! Lifecycle containment for a read-only role's command.
//!
//! A process group is the normal Unix lifetime boundary: every spawn is a
//! group leader and cancellation/timeout signals the group. `setsid()` (or a
//! Python `start_new_session=True`, or a double fork) leaves that group while
//! the descendant remains alive and reparented to launchd. A read-only role has
//! no business holding a process that outlives its command, so the runtime
//! needs a second, process-identity-based handle.
//!
//! Three mechanisms work together:
//!
//! 1. The command gets a unique `LEVELER_LIFECYCLE_TOKEN` in its environment.
//!    Descendants inherit it, and a final sweep SIGKILLs any process of this
//!    user whose environment still names it.
//! 2. While the command runs, a tracker follows forks through parent/process
//!    group links and records every descendant's (pid, start-time) identity.
//!    This catches a descendant that inherits the token but whose exec image
//!    (an Apple platform binary such as `sleep`) does not expose its
//!    environment through `KERN_PROCARGS2`.
//! 3. At the end of the command's lifetime — normally, by timeout, by
//!    cancellation or by a runtime-side drop — every tracked identity still
//!    matching its start time, and every token match, is killed.
//!
//! This is a kill switch, not a permission: it cannot grant anything, and a
//! process that cleared its environment still cannot read or write outside the
//! sandbox. Linux additionally runs confined commands in a PID namespace
//! (`bwrap --unshare-pid --die-with-parent`), which covers the
//! environment-stripping case entirely.

#[cfg(unix)]
use std::collections::HashMap;
#[cfg(unix)]
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;
#[cfg(unix)]
use std::sync::{Arc, Mutex};

#[cfg(unix)]
use nix::sys::signal::{Signal, kill};
#[cfg(unix)]
use nix::unistd::Pid;

/// The environment variable carrying this command's lifecycle token.
pub(crate) const LIFECYCLE_TOKEN_ENV: &str = "LEVELER_LIFECYCLE_TOKEN";

static NEXT_TOKEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// How often the tracker walks the process table. Dense at command start,
/// where a launcher usually forks and exits, and sparse afterwards.
#[cfg(unix)]
const TRACK_INTERVAL_FAST: std::time::Duration = std::time::Duration::from_millis(2);
#[cfg(unix)]
const TRACK_INTERVAL_SLOW: std::time::Duration = std::time::Duration::from_millis(100);
#[cfg(unix)]
const TRACK_FAST_WINDOW: std::time::Duration = std::time::Duration::from_secs(2);

/// A token unique to one command. Uniqueness is the property the sweep needs;
/// the value is not a credential, so a counter plus the process id and clock is
/// sufficient and does not pull a random source into this module.
pub(crate) fn new_token() -> String {
    let sequence = NEXT_TOKEN.fetch_add(1, Ordering::Relaxed);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos())
        .unwrap_or_default();
    format!("{}-{nanos:x}-{sequence:x}", std::process::id())
}

/// Tracks and reaps everything one read-only command started.
#[cfg(unix)]
pub(crate) struct LifecycleGuard {
    token: String,
    tracked: Arc<Mutex<HashMap<i32, u64>>>,
    stop: Arc<AtomicBool>,
    task: Option<tokio::task::JoinHandle<()>>,
}

#[cfg(unix)]
impl LifecycleGuard {
    /// Start tracking the tree rooted at `root_pid` (the direct child).
    pub(crate) fn start(token: String, root_pid: i32) -> Self {
        let mut initial = HashMap::new();
        if let Some(info) = process_info(root_pid) {
            initial.insert(root_pid, info.start);
        }
        let tracked = Arc::new(Mutex::new(initial));
        let stop = Arc::new(AtomicBool::new(false));
        let task = {
            let tracked = tracked.clone();
            let stop = stop.clone();
            let token = token.clone();
            tokio::spawn(async move { track(tracked, stop, token).await })
        };
        Self {
            token,
            tracked,
            stop,
            task: Some(task),
        }
    }

    /// Stop tracking and kill everything that still belongs to this command.
    /// Returns the number of signals sent; best-effort by design.
    pub(crate) fn reap(&mut self) -> usize {
        if let Some(task) = self.task.take() {
            self.stop.store(true, Ordering::Relaxed);
            task.abort();
        }
        let snapshot: Vec<(i32, u64)> = self
            .tracked
            .lock()
            .map(|tracked| tracked.iter().map(|(pid, start)| (*pid, *start)).collect())
            .unwrap_or_default();
        let self_pid = std::process::id() as i32;
        let mut killed = 0;
        for (pid, start) in snapshot {
            if pid <= 0 || pid == self_pid {
                continue;
            }
            let Some(info) = process_info(pid) else {
                continue;
            };
            if info.start != start {
                // The pid now names a different process; never signal it.
                continue;
            }
            if kill(Pid::from_raw(pid), Signal::SIGKILL).is_ok() {
                killed += 1;
            }
        }
        killed += kill_processes_with_token(&self.token);
        killed
    }
}

#[cfg(unix)]
impl Drop for LifecycleGuard {
    fn drop(&mut self) {
        self.reap();
    }
}

/// Follow forks for the life of one command.
///
/// The fast path asks the kernel for the direct children of every tracked pid.
/// That is a handful of `proc_listchildpids` calls per tick, so the tracker can
/// run at millisecond resolution without walking the whole process table — the
/// resolution a launcher that forks and exits immediately needs. A full-table
/// sweep every few hundred milliseconds is the backstop: it follows process
/// groups and the environment token, which also catches a child whose parent
/// died before the fast path named it.
#[cfg(unix)]
async fn track(tracked: Arc<Mutex<HashMap<i32, u64>>>, stop: Arc<AtomicBool>, token: String) {
    let started = std::time::Instant::now();
    let mut last_sweep = started
        .checked_sub(std::time::Duration::from_secs(1))
        .unwrap_or(started);
    loop {
        if stop.load(Ordering::Relaxed) {
            return;
        }
        // Fast path: direct children of every known process.
        let roots: Vec<i32> = tracked
            .lock()
            .map(|tracked| tracked.keys().copied().collect())
            .unwrap_or_default();
        for pid in roots {
            for child in direct_children(pid) {
                let Some(info) = process_info(child) else {
                    continue;
                };
                if let Ok(mut tracked) = tracked.lock() {
                    tracked.entry(child).or_insert(info.start);
                }
            }
        }
        // Backstop: process groups + environment token.
        if last_sweep.elapsed() >= TRACK_INTERVAL_SLOW {
            last_sweep = std::time::Instant::now();
            sweep_table(&tracked, &token);
        }
        let interval = if started.elapsed() < TRACK_FAST_WINDOW {
            TRACK_INTERVAL_FAST
        } else {
            TRACK_INTERVAL_SLOW
        };
        tokio::time::sleep(interval).await;
    }
}

/// Add every process whose parent, process group or environment names this
/// command.
#[cfg(unix)]
fn sweep_table(tracked: &Arc<Mutex<HashMap<i32, u64>>>, token: &str) {
    let Ok(pids) = crate::pty::process_ids() else {
        return;
    };
    let snapshot: Vec<(i32, ProcessInfo)> = pids
        .into_iter()
        .filter_map(|pid| Some((pid, process_info(pid)?)))
        .collect();
    let needle = format!("{LIFECYCLE_TOKEN_ENV}={token}");
    let Ok(mut tracked) = tracked.lock() else {
        return;
    };
    loop {
        let mut changed = false;
        for (pid, info) in &snapshot {
            if tracked.contains_key(pid) {
                continue;
            }
            if tracked.contains_key(&info.pgid)
                || tracked.contains_key(&info.ppid)
                || process_env_has(*pid, needle.as_bytes())
            {
                tracked.insert(*pid, info.start);
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
}

/// The direct children of one process, with no full-table walk.
#[cfg(target_os = "macos")]
fn direct_children(pid: i32) -> Vec<i32> {
    #[allow(unsafe_code)]
    fn list(pid: i32) -> Vec<i32> {
        let mut buffer = vec![0i32; 256];
        // SAFETY: the buffer is a writable array of i32 and the length is its
        // byte size; libproc writes at most that many bytes.
        let count = unsafe {
            nix::libc::proc_listchildpids(
                pid,
                buffer.as_mut_ptr().cast(),
                (buffer.len() * std::mem::size_of::<i32>()) as i32,
            )
        };
        if count <= 0 {
            return Vec::new();
        }
        buffer.truncate((count as usize).min(buffer.len()));
        buffer.retain(|child| *child > 0);
        buffer
    }
    list(pid)
}

#[cfg(target_os = "linux")]
fn direct_children(pid: i32) -> Vec<i32> {
    std::fs::read_to_string(format!("/proc/{pid}/task/{pid}/children"))
        .map(|text| {
            text.split_ascii_whitespace()
                .filter_map(|value| value.parse().ok())
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(all(unix, not(any(target_os = "linux", target_os = "macos"))))]
fn direct_children(_pid: i32) -> Vec<i32> {
    Vec::new()
}

/// SIGKILL every process of this user whose environment names `token`.
#[cfg(unix)]
pub(crate) fn kill_processes_with_token(token: &str) -> usize {
    let needle = format!("{LIFECYCLE_TOKEN_ENV}={token}");
    let self_pid = std::process::id() as i32;
    let mut killed = 0;
    let Ok(pids) = crate::pty::process_ids() else {
        return 0;
    };
    for pid in pids {
        if pid == self_pid || pid <= 0 {
            continue;
        }
        if !process_env_has(pid, needle.as_bytes()) {
            continue;
        }
        if kill(Pid::from_raw(pid), Signal::SIGKILL).is_ok() {
            killed += 1;
        }
    }
    killed
}

/// Windows owns the process tree with a Job Object; tracking adds nothing.
#[cfg(not(unix))]
pub(crate) struct LifecycleGuard;

#[cfg(not(unix))]
impl LifecycleGuard {
    pub(crate) fn start(_token: String, _root_pid: i32) -> Self {
        Self
    }

    pub(crate) fn reap(&mut self) -> usize {
        0
    }
}

#[cfg(unix)]
#[derive(Debug, Clone, Copy)]
struct ProcessInfo {
    ppid: i32,
    pgid: i32,
    start: u64,
}

#[cfg(target_os = "macos")]
fn process_info(pid: i32) -> Option<ProcessInfo> {
    #[allow(unsafe_code)]
    fn read(pid: i32) -> Option<ProcessInfo> {
        let mut info: nix::libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
        let size = std::mem::size_of::<nix::libc::proc_bsdinfo>() as i32;
        // SAFETY: `info` is a correctly sized, writable `proc_bsdinfo`, and
        // `proc_pidinfo` writes at most `size` bytes into it.
        let written = unsafe {
            nix::libc::proc_pidinfo(
                pid,
                nix::libc::PROC_PIDTBSDINFO,
                0,
                (&mut info as *mut nix::libc::proc_bsdinfo).cast(),
                size,
            )
        };
        if written != size {
            return None;
        }
        Some(ProcessInfo {
            ppid: info.pbi_ppid as i32,
            pgid: info.pbi_pgid as i32,
            start: info
                .pbi_start_tvsec
                .wrapping_mul(1_000_000)
                .wrapping_add(info.pbi_start_tvusec),
        })
    }
    read(pid)
}

#[cfg(target_os = "linux")]
fn process_info(pid: i32) -> Option<ProcessInfo> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // The command name is parenthesized and may itself contain spaces or
    // parentheses; every field after the last ')' is positional.
    let tail = stat.rsplit_once(')')?.1.trim_start();
    let fields: Vec<&str> = tail.split_ascii_whitespace().collect();
    // state=0, ppid=1, pgrp=2, ..., starttime=19
    let ppid = fields.get(1)?.parse().ok()?;
    let pgid = fields.get(2)?.parse().ok()?;
    let start = fields.get(19)?.parse().ok()?;
    Some(ProcessInfo { ppid, pgid, start })
}

#[cfg(all(unix, not(any(target_os = "linux", target_os = "macos"))))]
fn process_info(_pid: i32) -> Option<ProcessInfo> {
    None
}

#[cfg(target_os = "linux")]
fn process_env_has(pid: i32, needle: &[u8]) -> bool {
    let Ok(bytes) = std::fs::read(format!("/proc/{pid}/environ")) else {
        return false;
    };
    bytes.split(|byte| *byte == 0).any(|entry| entry == needle)
}

#[cfg(target_os = "macos")]
fn process_env_has(pid: i32, needle: &[u8]) -> bool {
    #[allow(unsafe_code)]
    fn read_env(pid: i32) -> Option<Vec<u8>> {
        // SAFETY: both `sysctl` calls use a live three-element MIB, and the
        // second writes at most `size` initialized bytes into a buffer of
        // exactly that length. The result is treated as untrusted OS data and
        // parsed with bounds checks below.
        unsafe {
            let mut mib = [nix::libc::CTL_KERN, nix::libc::KERN_PROCARGS2, pid];
            let mut size: nix::libc::size_t = 0;
            if nix::libc::sysctl(
                mib.as_mut_ptr(),
                mib.len() as u32,
                std::ptr::null_mut(),
                &mut size,
                std::ptr::null_mut(),
                0,
            ) != 0
                || size == 0
                || size > 1024 * 1024
            {
                return None;
            }
            let mut buffer = vec![0u8; size];
            if nix::libc::sysctl(
                mib.as_mut_ptr(),
                mib.len() as u32,
                buffer.as_mut_ptr().cast(),
                &mut size,
                std::ptr::null_mut(),
                0,
            ) != 0
            {
                return None;
            }
            buffer.truncate(size);
            Some(buffer)
        }
    }

    let Some(buffer) = read_env(pid) else {
        return false;
    };
    // KERN_PROCARGS2 layout: i32 argc, NUL-terminated executable path, zero
    // padding, argc NUL-terminated argv strings, then NUL-terminated env
    // strings to the end. Only the env section is evidence of inheritance;
    // argv may legitimately contain the token for a command that printed it.
    let Some(argc_bytes) = buffer.get(..4) else {
        return false;
    };
    let argc = i32::from_ne_bytes([argc_bytes[0], argc_bytes[1], argc_bytes[2], argc_bytes[3]]);
    if !(0..=4096).contains(&argc) {
        return false;
    }
    let mut cursor = 4usize;
    let skip_string = |buffer: &[u8], mut cursor: usize| -> Option<usize> {
        while cursor < buffer.len() && buffer[cursor] != 0 {
            cursor += 1;
        }
        (cursor < buffer.len()).then_some(cursor + 1)
    };
    let Some(next) = skip_string(&buffer, cursor) else {
        return false;
    };
    cursor = next;
    while cursor < buffer.len() && buffer[cursor] == 0 {
        cursor += 1;
    }
    for _ in 0..argc {
        let Some(next) = skip_string(&buffer, cursor) else {
            return false;
        };
        cursor = next;
    }
    let env = &buffer[cursor..];
    env.split(|byte| *byte == 0).any(|entry| entry == needle)
}

#[cfg(all(unix, not(any(target_os = "linux", target_os = "macos"))))]
fn process_env_has(_pid: i32, _needle: &[u8]) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_are_unique_per_command() {
        let a = new_token();
        let b = new_token();
        assert_ne!(a, b);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_user_binary_exposes_the_token_it_inherited() {
        // Apple platform binaries deliberately hide their environment from
        // `KERN_PROCARGS2`; a user-built binary exposes it. The tracker covers
        // the hidden case, so this asserts the token half on a case where the
        // kernel can answer.
        let token = new_token();
        let mut child = std::process::Command::new("python3")
            .args(["-c", "import time; time.sleep(5)"])
            .env(LIFECYCLE_TOKEN_ENV, &token)
            .spawn()
            .unwrap();
        let pid = child.id() as i32;
        std::thread::sleep(std::time::Duration::from_millis(300));
        let needle = format!("{LIFECYCLE_TOKEN_ENV}={token}");
        let found = process_env_has(pid, needle.as_bytes());
        let _ = child.kill();
        let _ = child.wait();
        assert!(found, "the kernel environment did not contain the token");
    }

    #[cfg(unix)]
    #[test]
    fn process_identity_reports_this_process() {
        let info = process_info(std::process::id() as i32).expect("self is visible");
        assert!(info.start > 0);
        assert!(info.pgid > 0);
    }
}
