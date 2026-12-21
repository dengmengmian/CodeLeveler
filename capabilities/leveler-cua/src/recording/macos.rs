//! One worker owns all native references. Its deadline and cleanup do not
//! depend on the agent loop or on a client continuing to poll for updates.

use super::RecordingStartError::{Rejected, Unknown};
use super::{RecordingStartError, RecordingState, RecordingStatus, RecordingTarget};
use std::{
    ffi::{CStr, CString, c_char, c_void},
    os::fd::AsRawFd,
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
    sync::{Arc, Condvar, Mutex, mpsc},
    time::{Duration, Instant},
};

#[repr(C)]
#[derive(Default)]
struct Media {
    duration_ms: u64,
    width: u32,
    height: u32,
    fps: f64,
}

unsafe extern "C" {
    fn leveler_record_available() -> *const c_char;
    fn leveler_record_displays(ids: *mut u32, capacity: u32, count: *mut u32) -> i32;
    fn leveler_record_start(
        id: u32,
        pid: u32,
        path: *const c_char,
        guard: extern "C" fn(*const c_void, bool) -> bool,
        context: *const c_void,
        out: *mut *mut c_void,
    ) -> *const c_char;
    fn leveler_record_check(
        handle: *mut c_void,
        duration_ms: *mut u64,
        bytes: *mut u64,
    ) -> *const c_char;
    fn leveler_record_finish(handle: *mut c_void, interrupted: *mut bool) -> *const c_char;
    fn leveler_record_probe(fd: i32, media: *mut Media) -> bool;
}

// SAFETY: each native entry returns either null or a static C string.
fn error(message: *const c_char) -> Option<String> {
    (!message.is_null()).then(|| {
        unsafe { CStr::from_ptr(message) }
            .to_string_lossy()
            .into_owned()
    })
}

pub fn available() -> Result<(), String> {
    // SAFETY: no pointers are passed or retained.
    error(unsafe { leveler_record_available() }).map_or(Ok(()), Err)
}

pub fn displays() -> Result<Vec<u32>, String> {
    available()?;
    let mut ids = [0u32; 64];
    let mut count = 0;
    // SAFETY: CoreGraphics writes at most capacity ids and one count.
    let result = unsafe { leveler_record_displays(ids.as_mut_ptr(), ids.len() as u32, &mut count) };
    if result != 0 || count == 0 || count as usize > ids.len() {
        return Err("could not enumerate active displays".into());
    }
    Ok(ids[..count as usize].to_vec())
}

#[path = "stage.rs"]
mod stage;
use stage::Stage;

#[path = "host.rs"]
mod host;
pub use host::{host_displays, serve_recording};
enum Capture {
    Native(*mut c_void),
    Companion(host::Remote),
}

struct Startup<'a> {
    cancel: &'a AtomicBool,
    stage: &'a Stage,
}

extern "C" fn still_ready(context: *const c_void, check_destination: bool) -> bool {
    // SAFETY: the Objective-C bridge invokes this callback synchronously
    // during leveler_record_start, never from its deferred callbacks.
    let startup = unsafe { &*context.cast::<Startup<'_>>() };
    (!check_destination || startup.stage.ready()) && !startup.cancel.load(Ordering::Acquire)
}

impl Capture {
    fn begin(
        id: u32,
        pid: u32,
        stage: &mut Stage,
        cancel: &AtomicBool,
    ) -> Result<Self, RecordingStartError> {
        let path = CString::new(stage.file.as_os_str().as_encoded_bytes())
            .map_err(|_| Rejected("invalid recording path".into()))?;
        let startup = Startup { cancel, stage };
        let context = std::ptr::from_ref(&startup).cast();
        if !still_ready(context, true) {
            return Err(Rejected(
                "recording startup cancelled or destination changed".into(),
            ));
        }
        let mut handle = std::ptr::null_mut();
        // SAFETY: path is copied before return. A non-null handle transfers
        // one retained reference to this worker even on post-dispatch error.
        let problem = error(unsafe {
            leveler_record_start(id, pid, path.as_ptr(), still_ready, context, &mut handle)
        });
        if cancel.load(Ordering::Acquire) || problem.is_some() {
            let reason = problem.unwrap_or_else(|| "recording startup cancelled".into());
            // The bridge transfers a handle immediately after startCapture,
            // including on later startup failure or cancellation.
            if handle.is_null() {
                return Err(Rejected(reason));
            }
            let _ = Self::Native(handle).finish(stage);
            return Err(Unknown(reason));
        }
        if handle.is_null() {
            return Err(Unknown("missing recording handle".into()));
        }
        Ok(Self::Native(handle))
    }

    fn check(&mut self) -> (u64, u64, Option<String>) {
        let handle = match self {
            Self::Native(handle) => *handle,
            Self::Companion(remote) => return remote.check(),
        };
        let (mut duration_ms, mut bytes) = (0, 0);
        // SAFETY: the worker has exclusive ownership until finish consumes it.
        let problem = error(unsafe { leveler_record_check(handle, &mut duration_ms, &mut bytes) });
        (duration_ms, bytes, problem)
    }

    fn finish(self, stage: &mut Stage) -> Result<(Media, bool), String> {
        let mut interrupted = false;
        // SAFETY: consumes the sole reference. No callback borrows the out parameter.
        let problem = match self {
            Self::Native(handle) => {
                error(unsafe { leveler_record_finish(handle, &mut interrupted) })
            }
            Self::Companion(remote) => remote.finish(&mut interrupted),
        };
        // The system can defer materializing the MP4 until finalization.
        // Bind it even on failure for descriptor-relative cleanup.
        let binding = stage.bind();
        if let Some(message) = problem {
            return Err(message);
        }
        binding?;
        let source = stage.source()?;
        let mut media = Media::default();
        // SAFETY: the source stays open and the out parameter is stack-owned.
        if !unsafe { leveler_record_probe(source.as_raw_fd(), &mut media) } {
            return Err("recording media verification failed".into());
        }
        Ok((media, interrupted))
    }
}

struct Control {
    status: RecordingStatus,
    command: Option<End>,
}

type Shared = Arc<(Mutex<Control>, Condvar)>;

#[derive(Clone, Copy)]
enum End {
    Stop,
    Cancel,
    Limit,
    Interrupted,
}

pub struct RecordingSession {
    shared: Shared,
}

impl RecordingSession {
    pub fn start(target: RecordingTarget, output: &Path, max_seconds: u32) -> Result<Self, String> {
        Self::start_cancellable(
            target,
            output,
            max_seconds,
            Arc::new(AtomicBool::new(false)),
        )
    }

    pub fn start_cancellable(
        target: RecordingTarget,
        output: &Path,
        max_seconds: u32,
        cancel: Arc<AtomicBool>,
    ) -> Result<Self, String> {
        Self::start_with_lease(target, output, max_seconds, cancel, None)
            .map_err(|error| error.to_string())
    }

    /// Keep the host's existing output reservation alive in the worker until
    /// finalization, including after a timeout or a dropped caller.
    pub fn start_with_lease(
        target: RecordingTarget,
        output: &Path,
        max_seconds: u32,
        cancel: Arc<AtomicBool>,
        lease: Option<Arc<dyn Send + Sync>>,
    ) -> Result<Self, RecordingStartError> {
        Self::start_on_host(None, target, output, max_seconds, cancel, lease)
    }

    pub fn start_on_host(
        host: Option<std::path::PathBuf>,
        target: RecordingTarget,
        output: &Path,
        max_seconds: u32,
        cancel: Arc<AtomicBool>,
        lease: Option<Arc<dyn Send + Sync>>,
    ) -> Result<Self, RecordingStartError> {
        if cancel.load(Ordering::Acquire) {
            return Err(Rejected("recording startup cancelled".into()));
        }
        if !(1..=3600).contains(&max_seconds) {
            return Err(Rejected(
                "recording duration must be 1..3600 seconds".into(),
            ));
        }
        let (id, pid) = match target {
            RecordingTarget::Window { id, pid }
                if id != 0 && id <= u32::MAX.into() && pid != 0 && pid <= i32::MAX as u32 =>
            {
                (id as u32, pid)
            }
            RecordingTarget::Display { id } if id != 0 => (id, 0),
            _ => return Err(Rejected("invalid recording target".into())),
        };
        let mut stage = Stage::new(output).map_err(Rejected)?;
        if host.is_none() {
            available().map_err(Rejected)?;
        }
        let shared = Arc::new((
            Mutex::new(Control {
                command: None,
                status: RecordingStatus {
                    target,
                    format: "mp4",
                    state: RecordingState::Recording,
                    reason: "started".into(),
                    path: None,
                    duration_ms: 0,
                    width: 0,
                    height: 0,
                    fps: 0.0,
                    bytes: 0,
                    finalized: false,
                },
            }),
            Condvar::new(),
        ));
        let (started, ready) = mpsc::sync_channel(0);
        let worker = shared.clone();
        let startup_cancel = cancel.clone();
        std::thread::Builder::new()
            .name("leveler-recording".into())
            .spawn(move || {
                let started_capture = match host {
                    Some(path) => host::Remote::begin(
                        &path,
                        target,
                        &stage.file,
                        max_seconds,
                        &startup_cancel,
                    ),
                    None => Capture::begin(id, pid, &mut stage, &startup_cancel),
                };
                let capture = match started_capture {
                    Ok(capture) => capture,
                    Err(message) => {
                        drop(stage);
                        let _ = started.send(Err(message));
                        return;
                    }
                };
                let deadline = Instant::now() + Duration::from_secs(max_seconds.into());
                if started.send(Ok(())).is_err() {
                    let _ = capture.finish(&mut stage);
                    return;
                }
                record(capture, stage, deadline, worker, lease);
            })
            .map_err(|e| Rejected(format!("cannot spawn recording worker: {e}")))?;
        ready.recv_timeout(Duration::from_secs(25)).map_err(|_| {
            cancel.store(true, Ordering::Release);
            Unknown("recording startup unavailable".into())
        })??;
        Ok(Self { shared })
    }

    pub fn status(&self) -> RecordingStatus {
        self.shared
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .status
            .clone()
    }

    pub fn stop(&self) -> RecordingStatus {
        self.end(End::Stop)
    }

    /// Cancellation discards the private staging file. A completed publication
    /// cannot be revoked by a late cancel.
    pub fn cancel(&self) -> RecordingStatus {
        self.end(End::Cancel)
    }

    fn end(&self, command: End) -> RecordingStatus {
        let (mutex, changed) = &*self.shared;
        let mut state = mutex.lock().unwrap_or_else(|e| e.into_inner());
        if state.status.state == RecordingState::Recording
            || (state.status.state == RecordingState::Stopping
                && state.command.is_none()
                && matches!(command, End::Cancel))
        {
            state.status.state = RecordingState::Stopping;
            state.status.reason = "stop requested".into();
            state.command = Some(command);
            changed.notify_all();
        }
        let (result, _) = changed
            .wait_timeout_while(state, Duration::from_secs(20), |s| !s.status.is_terminal())
            .unwrap_or_else(|e| e.into_inner());
        result.status.clone()
    }
}

impl Drop for RecordingSession {
    fn drop(&mut self) {
        self.cancel();
    }
}

fn record(
    mut capture: Capture,
    mut stage: Stage,
    deadline: Instant,
    shared: Shared,
    lease: Option<Arc<dyn Send + Sync>>,
) {
    let (mutex, changed) = &*shared;
    let (end, mut result) = loop {
        let state = mutex.lock().unwrap_or_else(|e| e.into_inner());
        let remaining = deadline.saturating_duration_since(Instant::now());
        let (state, _) = changed
            .wait_timeout_while(state, remaining.min(Duration::from_millis(200)), |s| {
                s.command.is_none()
            })
            .unwrap_or_else(|e| e.into_inner());
        drop(state);
        // Native calls must not block status or admission of a cancellation.
        let (duration_ms, bytes, problem) = capture.check();
        let mut state = mutex.lock().unwrap_or_else(|e| e.into_inner());
        state.status.duration_ms = duration_ms;
        state.status.bytes = bytes;
        // Settle the first accepted user command and external termination
        // atomically. An accepted cancellation must never publish a file.
        let (end, reason) = match (state.command, problem) {
            (Some(End::Cancel), _) => (End::Cancel, "cancelled".into()),
            (_, Some(problem)) => (End::Interrupted, problem),
            (Some(End::Stop), None) => (End::Stop, "stopped".into()),
            _ if Instant::now() >= deadline => (End::Limit, "duration_limit".into()),
            _ => continue,
        };
        state.status.state = RecordingState::Stopping;
        state.status.reason = reason;
        break (end, state.status.clone());
    };
    result.bytes = 0;
    let closed = capture.finish(&mut stage);
    let mut interrupted = matches!(end, End::Interrupted);
    match closed {
        Ok((media, lost)) => {
            result.duration_ms = media.duration_ms;
            result.width = media.width;
            result.height = media.height;
            result.fps = media.fps;
            result.finalized = true;
            if lost && !interrupted {
                result.reason = "recording interrupted while stopping".into();
                interrupted = true;
            }
        }
        Err(message) => result.reason = format!("{}: {message}", result.reason),
    }
    // A target can disappear before the user cancels. Honor that cancel
    // right up to the publication boundary, even during asynchronous close.
    let accepted = *mutex
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .command
        .get_or_insert(end);
    result.state = if matches!(accepted, End::Cancel) {
        if !matches!(end, End::Cancel) {
            result.reason = format!("cancelled: {}", result.reason);
        }
        RecordingState::Cancelled
    } else if !result.finalized {
        RecordingState::Failed
    } else if let Err(message) = stage.publish(&mut result) {
        result.reason = format!("{}: {message}", result.reason);
        RecordingState::Failed
    } else if interrupted {
        RecordingState::Partial
    } else {
        RecordingState::Completed
    };
    drop(stage);
    drop(lease);
    mutex.lock().unwrap_or_else(|e| e.into_inner()).status = result;
    changed.notify_all();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        os::unix::fs::{MetadataExt, PermissionsExt},
    };

    fn state() -> RecordingStatus {
        RecordingStatus {
            target: RecordingTarget::Window { id: 1, pid: 1 },
            format: "mp4",
            state: RecordingState::Stopping,
            reason: "stopped".into(),
            path: None,
            duration_ms: 0,
            width: 0,
            height: 0,
            fps: 0.0,
            bytes: 0,
            finalized: false,
        }
    }

    #[test]
    fn moved_parent_cleans_only_owned_staging() {
        let base = tempfile::tempdir().unwrap();
        let original = base.path().join("original");
        let moved = base.path().join("moved");
        fs::create_dir(&original).unwrap();
        let mut stage = Stage::new(&original.join("final.mp4")).unwrap();
        fs::write(&stage.file, "owned").unwrap();
        stage.bind().unwrap();
        fs::rename(&original, &moved).unwrap();
        fs::create_dir_all(stage.file.parent().unwrap()).unwrap();
        fs::write(&stage.file, "other").unwrap();
        let replacement = stage.file.clone();
        assert!(stage.publish(&mut state()).is_err());
        drop(stage);
        assert_eq!(fs::read_dir(&moved).unwrap().count(), 0);
        assert_eq!(fs::read(replacement).unwrap(), b"other");
    }

    #[test]
    fn replacement_file_is_not_published_or_chmodded() {
        let base = tempfile::tempdir().unwrap();
        let output = base.path().join("final.mp4");
        let mut stage = Stage::new(&output).unwrap();
        fs::write(&stage.file, "owned").unwrap();
        stage.bind().unwrap();
        let other = base.path().join("other.mp4");
        fs::write(&other, "other").unwrap();
        fs::set_permissions(&other, fs::Permissions::from_mode(0o640)).unwrap();
        fs::remove_file(&stage.file).unwrap();
        fs::hard_link(&other, &stage.file).unwrap();
        assert!(stage.publish(&mut state()).is_err());
        assert!(!output.exists());
        assert_eq!(other.metadata().unwrap().mode() & 0o777, 0o640);
    }

    #[test]
    fn media_change_after_probe_cannot_publish() {
        let base = tempfile::tempdir().unwrap();
        let output = base.path().join("final.mp4");
        let mut stage = Stage::new(&output).unwrap();
        fs::write(&stage.file, "probed").unwrap();
        stage.bind().unwrap();
        fs::write(&stage.file, "changed after probe").unwrap();
        assert!(stage.publish(&mut state()).is_err());
        assert!(!output.exists());
    }

    #[test]
    fn startup_guard_rechecks_destination_and_cancellation() {
        let base = tempfile::tempdir().unwrap();
        let stage = Stage::new(&base.path().join("final.mp4")).unwrap();
        let cancel = AtomicBool::new(false);
        let startup = Startup {
            stage: &stage,
            cancel: &cancel,
        };
        let context = std::ptr::from_ref(&startup).cast();
        assert!(still_ready(context, true));
        fs::write(&stage.file, "already there").unwrap();
        assert!(!still_ready(context, true));
        fs::remove_file(&stage.file).unwrap();
        cancel.store(true, Ordering::Release);
        assert!(!still_ready(context, true));
        assert!(!still_ready(context, false));
    }

    #[test]
    fn cancelled_start_does_not_touch_the_destination() {
        let result = RecordingSession::start_cancellable(
            RecordingTarget::Window {
                id: u64::from(u32::MAX),
                pid: std::process::id(),
            },
            Path::new("never-open.mp4"),
            3,
            Arc::new(std::sync::atomic::AtomicBool::new(true)),
        );
        assert!(
            result
                .err()
                .is_some_and(|reason| reason.contains("cancelled"))
        );
    }
}
