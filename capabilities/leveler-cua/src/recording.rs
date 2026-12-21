//! Bounded native recording. The caller owns destination and target authorization.

use serde::Serialize;
use std::path::PathBuf;

#[derive(Clone, Copy, Debug, Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum RecordingTarget {
    Window { id: u64, pid: u32 },
    Display { id: u32 },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecordingState {
    Recording,
    Stopping,
    Completed,
    Partial,
    Cancelled,
    Failed,
}

/// Distinguish a refusal before startCapture from an unconfirmed native start.
#[derive(Debug, thiserror::Error)]
pub enum RecordingStartError {
    #[error("{0}")]
    Rejected(String),
    #[error("{0}")]
    Unknown(String),
}

#[derive(Clone, Debug, Serialize)]
pub struct RecordingStatus {
    pub target: RecordingTarget,
    pub format: &'static str,
    pub state: RecordingState,
    pub reason: String,
    pub path: Option<PathBuf>,
    /// The live media clock while recording, then the probed file duration.
    pub duration_ms: u64,
    pub width: u32,
    pub height: u32,
    /// Nominal track rate. Screen content may have a variable frame rate.
    pub fps: f64,
    pub bytes: u64,
    /// Container finalized and probed. Only a published result has a path.
    pub finalized: bool,
}

impl RecordingStatus {
    pub fn is_terminal(&self) -> bool {
        !matches!(
            self.state,
            RecordingState::Recording | RecordingState::Stopping
        )
    }
}

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub use macos::{RecordingSession, available, displays, host_displays, serve_recording};

#[cfg(not(target_os = "macos"))]
mod unsupported {
    use super::{RecordingStatus, RecordingTarget};
    use std::path::Path;

    const UNSUPPORTED: &str = "native recording unsupported on this platform";

    pub fn available() -> Result<(), String> {
        Err(UNSUPPORTED.into())
    }

    pub fn displays() -> Result<Vec<u32>, String> {
        Err(UNSUPPORTED.into())
    }

    pub enum RecordingSession {}

    impl RecordingSession {
        pub fn start(_: RecordingTarget, _: &Path, _: u32) -> Result<Self, String> {
            Err(UNSUPPORTED.into())
        }

        pub fn start_cancellable(
            _: RecordingTarget,
            _: &Path,
            _: u32,
            _: std::sync::Arc<std::sync::atomic::AtomicBool>,
        ) -> Result<Self, String> {
            Err(UNSUPPORTED.into())
        }

        pub fn start_with_lease(
            _: RecordingTarget,
            _: &Path,
            _: u32,
            _: std::sync::Arc<std::sync::atomic::AtomicBool>,
            _: Option<std::sync::Arc<dyn Send + Sync>>,
        ) -> Result<Self, super::RecordingStartError> {
            Err(super::RecordingStartError::Rejected(UNSUPPORTED.into()))
        }

        pub fn status(&self) -> RecordingStatus {
            match *self {}
        }
        pub fn stop(&self) -> RecordingStatus {
            match *self {}
        }
        pub fn cancel(&self) -> RecordingStatus {
            match *self {}
        }
    }
}
#[cfg(not(target_os = "macos"))]
pub use unsupported::{RecordingSession, available, displays};
