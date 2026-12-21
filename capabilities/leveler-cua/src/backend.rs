//! The platform boundary.
//!
//! Adapted in part from Cua Driver d7c182f4 (MIT, Copyright (c) 2026 Cua AI,
//! Inc.): cua-driver-core/src/tool.rs (DesktopLane) and
//! platform-macos/src/tools/invoke_menu.rs (PressAdmission).
//!
//! A backend performs mechanical observation and input. It does not decide
//! whether an action is allowed, whether a reference is current, or what the
//! model should do next; those are owned by the tool and the facade.

use crate::CuaError;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, TryLockError};
use std::time::{Duration, Instant};

use crate::error::CuaResult;
use crate::types::{
    ActOutcome, AppInfo, Availability, Node, ResolvedAction, Screenshot, WindowInfo,
};

pub(crate) trait Backend: Send {
    fn availability(&mut self) -> CuaResult<Availability>;
    fn apps(&mut self) -> CuaResult<Vec<AppInfo>>;
    fn windows(&mut self, session: &str, app: Option<&str>) -> CuaResult<Vec<WindowInfo>>;
    fn verify(
        &mut self,
        _session: &str,
        _window: u64,
        _pid: u32,
        _check: &serde_json::Value,
        _admission: &Admission,
    ) -> CuaResult<serde_json::Value> {
        Err(CuaError::Unsupported(
            "window verification is unavailable".into(),
        ))
    }
    fn tree(
        &mut self,
        session: &str,
        window: u64,
        depth: u32,
        max_nodes: u32,
        cancel: &AtomicBool,
    ) -> CuaResult<(WindowInfo, Node, bool)>;
    fn screenshot(
        &mut self,
        session: &str,
        window: Option<u64>,
        expected: Option<&crate::state::ObservedWindow>,
        admission: &Admission,
    ) -> CuaResult<Screenshot>;
    fn act(
        &mut self,
        session: &str,
        action: &ResolvedAction,
        admission: &Admission,
    ) -> CuaResult<ActOutcome>;
}

/// A backend that can only answer why it is not there. Non-supported targets
/// use it, and tests construct it to exercise admission without a desktop.
#[cfg(any(all(test, target_os = "macos"), not(any(target_os = "macos", windows))))]
pub(crate) struct Unavailable {
    detail: String,
}

#[cfg(any(all(test, target_os = "macos"), not(any(target_os = "macos", windows))))]
impl Unavailable {
    pub(crate) fn new(detail: impl Into<String>) -> Self {
        Self {
            detail: detail.into(),
        }
    }

    fn error(&self) -> crate::error::CuaError {
        crate::error::CuaError::Unsupported(self.detail.clone())
    }
}

#[cfg(any(all(test, target_os = "macos"), not(any(target_os = "macos", windows))))]
impl Backend for Unavailable {
    fn availability(&mut self) -> CuaResult<Availability> {
        Ok(Availability {
            platform: std::env::consts::OS.to_string(),
            supported: false,
            interactive_session: false,
            accessibility: crate::types::PermissionState::Unsupported,
            screen_recording: crate::types::PermissionState::Unsupported,
            notes: vec![self.detail.clone()],
        })
    }
    fn apps(&mut self) -> CuaResult<Vec<AppInfo>> {
        Err(self.error())
    }
    fn windows(&mut self, _session: &str, _app: Option<&str>) -> CuaResult<Vec<WindowInfo>> {
        Err(self.error())
    }
    fn tree(
        &mut self,
        _session: &str,
        _window: u64,
        _depth: u32,
        _max_nodes: u32,
        _cancel: &AtomicBool,
    ) -> CuaResult<(WindowInfo, Node, bool)> {
        Err(self.error())
    }
    fn screenshot(
        &mut self,
        _session: &str,
        _window: Option<u64>,
        _expected: Option<&crate::state::ObservedWindow>,
        _admission: &Admission,
    ) -> CuaResult<Screenshot> {
        Err(self.error())
    }
    fn act(
        &mut self,
        _session: &str,
        _action: &ResolvedAction,
        _admission: &Admission,
    ) -> CuaResult<ActOutcome> {
        Err(self.error())
    }
}

// A call may outlive its waiter. Adapt Cua Driver's PressAdmission to
// distinguish losing the race before a mutation from losing its receipt.
const WAITING: u8 = 0;
const IN_FLIGHT: u8 = 1;
const ACCEPTED: u8 = 2;
const STOPPED: u8 = 4;

pub(crate) struct Admission {
    pub cancel: Arc<AtomicBool>,
    pub deadline: Instant,
    progress: AtomicU8,
}

impl Admission {
    pub fn new(deadline: Instant, cancel: Arc<AtomicBool>) -> Self {
        Self {
            deadline,
            cancel,
            progress: AtomicU8::new(WAITING),
        }
    }

    pub fn check(&self) -> CuaResult<()> {
        if self.cancel.load(Ordering::Acquire) {
            Err(CuaError::Cancelled)
        } else if Instant::now() >= self.deadline {
            Err(CuaError::Timeout("desktop call deadline expired".into()))
        } else {
            Ok(())
        }
    }

    pub fn lock<'a, T>(&self, lock: &'a Mutex<T>) -> CuaResult<MutexGuard<'a, T>> {
        loop {
            self.check()?;
            match lock.try_lock() {
                Ok(guard) => return Ok(guard),
                Err(TryLockError::Poisoned(error)) => return Ok(error.into_inner()),
                Err(TryLockError::WouldBlock) => {
                    std::thread::park_timeout(Duration::from_millis(5))
                }
            }
        }
    }

    pub fn lock_input(&self, path: &std::path::Path) -> CuaResult<std::fs::File> {
        use std::fs::{OpenOptions, TryLockError};
        let failure = |error: std::io::Error| CuaError::Backend {
            backend: crate::platform::imp::NAME,
            detail: format!("desktop input lock unavailable: {error}"),
        };
        // The host owns the trusted base. Create missing descendants
        // individually, without treating a symlink as an existing directory.
        let parent = path
            .parent()
            .filter(|_| path.is_absolute())
            .ok_or_else(|| CuaError::InvalidAction("desktop lock path must be absolute".into()))?;
        let mut missing = Vec::new();
        for dir in parent.ancestors() {
            match dir.symlink_metadata() {
                Ok(metadata) if metadata.is_dir() => break,
                Ok(_) => {
                    return Err(CuaError::InvalidAction(
                        "invalid desktop lock directory".into(),
                    ));
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => missing.push(dir),
                Err(error) => return Err(failure(error)),
            }
        }
        let builder = std::fs::DirBuilder::new();
        #[cfg(unix)]
        let builder = {
            use std::os::unix::fs::DirBuilderExt;
            let mut private = builder;
            private.mode(0o700);
            private
        };
        for dir in missing.into_iter().rev() {
            self.check()?;
            if let Err(error) = builder.create(dir)
                && (error.kind() != std::io::ErrorKind::AlreadyExists
                    || !dir.symlink_metadata().map_err(failure)?.is_dir())
            {
                return Err(failure(error));
            }
        }
        let mut open = OpenOptions::new();
        open.create(true).read(true).write(true).truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            open.mode(0o600)
                .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x00200000;
            open.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
        }
        self.check()?;
        let file = open.open(path).map_err(failure)?;
        let metadata = file.metadata().map_err(failure)?;
        #[cfg(windows)]
        let invalid = {
            use std::os::windows::fs::MetadataExt;
            const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
            metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
        };
        #[cfg(not(windows))]
        let invalid = false;
        if invalid || !metadata.is_file() {
            return Err(CuaError::InvalidAction(
                "desktop lock must be a regular file".into(),
            ));
        }
        loop {
            self.check()?;
            match file.try_lock() {
                Ok(()) => return Ok(file),
                Err(TryLockError::WouldBlock) => {
                    std::thread::park_timeout(Duration::from_millis(5))
                }
                Err(TryLockError::Error(error)) => return Err(failure(error)),
            }
        }
    }

    // Only the worker can start a mutation. The waiter can revoke it
    // concurrently; once STOPPED wins, no subsequent event can be sent.
    #[cfg_attr(not(any(target_os = "macos", windows, test)), allow(dead_code))]
    pub fn send<T>(&self, mutation: impl FnOnce() -> CuaResult<T>) -> CuaResult<T> {
        self.check()?;
        let previous = self
            .progress
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |phase| {
                matches!(phase, WAITING | ACCEPTED).then_some(IN_FLIGHT)
            })
            .map_err(|_| CuaError::Cancelled)?;
        let result = mutation();
        let next = match &result {
            Ok(_) => ACCEPTED,
            Err(CuaError::Backend { .. }) => IN_FLIGHT,
            Err(_) => previous,
        };
        let _ =
            self.progress
                .compare_exchange(IN_FLIGHT, next, Ordering::AcqRel, Ordering::Acquire);
        result
    }

    pub fn stop(&self, error: CuaError) -> CuaError {
        let phase = self.progress.fetch_or(STOPPED, Ordering::AcqRel) & !STOPPED;
        if matches!(error, CuaError::Timeout(_) | CuaError::Cancelled) {
            self.cancel.store(true, Ordering::Release);
        }
        match (phase, &error) {
            (_, CuaError::Partial(_) | CuaError::EffectUnknown(_)) => error,
            (ACCEPTED, _) => CuaError::Partial(error.to_string()),
            (IN_FLIGHT, _) => CuaError::EffectUnknown(error.to_string()),
            _ => error,
        }
    }
}

/// Whether a capture still describes the window observed before and after it.
/// Pixel identity and target identity travel together; a moved, closed or
/// swapped window never yields unrelated pixels.
#[cfg(any(test, target_os = "macos", windows))]
pub(crate) fn capture_result_matches(
    before: &WindowInfo,
    after: &WindowInfo,
    result: &Screenshot,
) -> bool {
    before.id == after.id
        && before.pid == after.pid
        && before.app == after.app
        && before.bounds == after.bounds
        && result.window.as_ref() == Some(before)
        && result.bounds == before.bounds
}

#[cfg(test)]
mod tests {
    use super::*;

    fn admission() -> Admission {
        Admission::new(
            Instant::now() + Duration::from_secs(3),
            Arc::new(AtomicBool::new(false)),
        )
    }

    #[test]
    fn cancelled_in_flight_is_unknown_and_late_success_cannot_rearm() {
        let gate = admission();
        gate.send(|| {
            assert!(matches!(
                gate.stop(CuaError::Cancelled),
                CuaError::EffectUnknown(_)
            ));
            Ok(())
        })
        .unwrap();
        assert!(
            gate.send(|| -> CuaResult<()> { panic!("unexpected second mutation") })
                .is_err()
        );
        assert!(matches!(
            gate.stop(CuaError::Cancelled),
            CuaError::EffectUnknown(_)
        ));
    }

    #[test]
    fn capture_refuses_a_window_that_changed_during_capture() {
        let before = WindowInfo {
            id: 1,
            pid: 2,
            app: "sample".into(),
            title: "title".into(),
            bounds: crate::Bounds {
                x: 0.,
                y: 0.,
                width: 100.,
                height: 60.,
            },
            on_screen: true,
            focused: true,
        };
        for changed in ["pid", "geometry", "wrong_surface"] {
            let mut after = before.clone();
            match changed {
                "pid" => after.pid += 1,
                "geometry" => after.bounds.x += 1.,
                _ => {}
            }
            let result = Screenshot {
                capture_id: None,
                bounds: before.bounds,
                png: vec![1],
                width: 100,
                height: 60,
                scale: 1.,
                target: "sample".into(),
                window: if changed == "wrong_surface" {
                    None
                } else {
                    Some(before.clone())
                },
            };
            assert!(
                !capture_result_matches(&before, &after, &result),
                "{changed}: unrelated pixels returned"
            );
        }
        let after = before.clone();
        let result = Screenshot {
            capture_id: None,
            bounds: before.bounds,
            png: vec![1],
            width: 100,
            height: 60,
            scale: 1.,
            target: "sample".into(),
            window: Some(before.clone()),
        };
        assert!(capture_result_matches(&before, &after, &result));
    }
}
