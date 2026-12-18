//! The stale-write guard: detect that a file changed between the read that
//! shaped the model's patch and the write that applies it.
//!
//! There used to be a repeated-read guard here too, which annotated a read
//! when the model asked for the same unchanged range again. That is a judgement
//! about the model's reasoning, not a fact about the filesystem, and the
//! harness does not make it (`docs/ARCHITECTURE.md` §1.1).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// Incremental fingerprint for streamed file reads.
#[derive(Debug, Clone, Copy)]
pub struct ContentFingerprint(u64);

impl Default for ContentFingerprint {
    fn default() -> Self {
        Self(0xcbf29ce484222325)
    }
}

impl ContentFingerprint {
    /// Add the next byte chunk.
    pub fn update(&mut self, bytes: &[u8]) {
        for byte in bytes {
            self.0 ^= u64::from(*byte);
            self.0 = self.0.wrapping_mul(0x100000001b3);
        }
    }

    /// Final stable 64-bit value.
    pub fn finish(self) -> u64 {
        self.0
    }
}

/// One structured file-read observation recorded by the `read` tool.
///
/// This is a fact about what the model was shown (path, line window, file
/// version) — never file content. A fold can reference it so the model knows
/// what it already read and whether the file still matches that version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileReadObservation {
    pub path: PathBuf,
    pub fingerprint: u64,
    pub total_lines: usize,
    pub file_bytes: u64,
    pub start_line: usize,
    pub end_line: usize,
    /// Monotonic observation order within this process; larger is newer.
    pub sequence: u64,
}

/// Whether a file still matches the version a read observation recorded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileObservationStatus {
    Unchanged,
    Changed,
    Removed,
    Unavailable,
}

impl FileObservationStatus {
    pub fn label(self) -> &'static str {
        match self {
            Self::Unchanged => "unchanged since read",
            Self::Changed => "changed since read (old content is stale; re-read current file)",
            Self::Removed => "removed or unavailable since read (re-read if needed)",
            Self::Unavailable => "version unavailable in this process (re-read to confirm)",
        }
    }
}

/// Fingerprints of files as the agent last saw them, so a write can tell whether
/// the file changed underneath it.
///
/// A model builds a patch from the contents it read. If a `command`, another
/// sub-agent, or the user rewrites that file in between, applying the patch would
/// silently discard their change. Untracked files are never blocked: this only
/// catches the read → outside-write → patch sequence.
///
/// The fingerprint is a non-cryptographic hash. It detects accidental drift, not
/// a deliberate collision.
#[derive(Default)]
pub struct FileStateTracker {
    /// Keyed by the RESOLVED resource identity (canonical absolute path), not
    /// by the model's spelling. `a.rs`, `./a.rs` and a symlink to the same
    /// object must be one entry, or a stale-write check can be bypassed by
    /// changing how the path is written.
    seen: Mutex<HashMap<PathBuf, u64>>,
    /// Request path (lexically normalized) -> canonical object it resolved to
    /// when observed. A path whose target changes (symlink/parent swap) must
    /// not silently reach a different object that happens to be observed too.
    identities: Mutex<HashMap<PathBuf, PathBuf>>,
    /// Access metadata captured alongside the content observation. A permission
    /// change is an external modification even when the bytes are unchanged.
    metadata: Mutex<HashMap<PathBuf, u64>>,
    /// A resumed process has no in-memory observations. When set, an existing
    /// file with no observation is NOT "untracked and therefore writable": it
    /// is an unknown version, and the writer must read it again first. New
    /// files are still creatable; a fresh process keeps the old behavior.
    require_observation: AtomicBool,
    /// Structured read facts for the working-set reference row.
    observations: Mutex<HashMap<PathBuf, FileReadObservation>>,
    next_observation_sequence: AtomicU64,
}

/// What the tracker knows about a path's current contents.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Staleness {
    /// The contents equal the last observation, or no observation was ever
    /// required.
    Unchanged,
    /// An observation exists and the on-disk bytes differ from it.
    Changed,
    /// No observation exists and this window requires one (after resume).
    /// This is not evidence that someone else edited the file.
    Unobserved,
}

impl FileStateTracker {
    /// Platform access metadata that matters to an external change check.
    fn metadata_token(path: &Path) -> Option<u64> {
        let meta = std::fs::metadata(path).ok()?;
        Some(metadata_token_of(&meta))
    }

    /// Fingerprint an in-memory byte slice using the same incremental algorithm
    /// as [`ContentFingerprint`].
    pub fn fingerprint(content: &[u8]) -> u64 {
        let mut fingerprint = ContentFingerprint::default();
        fingerprint.update(content);
        fingerprint.finish()
    }

    /// Mark this tracker as belonging to a resumed execution window. From then
    /// on an unobserved existing file is an unknown version; the model must
    /// read it before overwriting. This closes the resume fail-open without
    /// persisting file contents or blocking new-file creation.
    pub fn set_require_observation(&self, require: bool) {
        self.require_observation.store(require, Ordering::SeqCst);
    }

    /// Whether unobserved paths are treated as unknown versions.
    pub fn require_observation(&self) -> bool {
        self.require_observation.load(Ordering::SeqCst)
    }

    /// Record the contents of `path` as the agent now knows them. Call after a
    /// read, and after a write, so the agent's own edits do not look stale.
    pub fn record(&self, path: &Path, content: &[u8]) {
        self.record_fingerprint(path, Self::fingerprint(content));
    }

    /// Record a fingerprint produced while streaming the file.
    pub fn record_fingerprint(&self, path: &Path, fingerprint: u64) {
        self.seen
            .lock()
            .unwrap()
            .insert(path.to_path_buf(), fingerprint);
        if let Some(token) = Self::metadata_token(path) {
            self.metadata
                .lock()
                .unwrap()
                .insert(path.to_path_buf(), token);
        }
    }

    /// Record one structured `read` observation: the file version and the
    /// line window the model was shown. Keeps the write guard's fingerprint
    /// in sync through [`Self::record_fingerprint`].
    #[allow(clippy::too_many_arguments)]
    pub fn record_read(
        &self,
        path: &Path,
        fingerprint: u64,
        total_lines: usize,
        file_bytes: u64,
        start_line: usize,
        end_line: usize,
    ) {
        self.record_fingerprint(path, fingerprint);
        let sequence = self
            .next_observation_sequence
            .fetch_add(1, Ordering::Relaxed)
            .saturating_add(1);
        self.observations.lock().unwrap().insert(
            path.to_path_buf(),
            FileReadObservation {
                path: path.to_path_buf(),
                fingerprint,
                total_lines,
                file_bytes,
                start_line,
                end_line,
                sequence,
            },
        );
    }

    /// Structured read facts recorded in this process, newest last.
    pub fn observations(&self) -> Vec<FileReadObservation> {
        let mut out: Vec<FileReadObservation> = self
            .observations
            .lock()
            .unwrap()
            .values()
            .cloned()
            .collect();
        out.sort_by_key(|observation| observation.sequence);
        out
    }

    /// Compare the current on-disk bytes with the version this observation
    /// recorded. Reads the file again; callers use it at fold boundaries, not
    /// per round. A missing/unreadable file is reported honestly, never as
    /// unchanged.
    pub fn observation_status(&self, observation: &FileReadObservation) -> FileObservationStatus {
        match std::fs::read(&observation.path) {
            Ok(bytes) if Self::fingerprint(&bytes) == observation.fingerprint => {
                FileObservationStatus::Unchanged
            }
            Ok(_) => FileObservationStatus::Changed,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                FileObservationStatus::Removed
            }
            Err(_) => FileObservationStatus::Unavailable,
        }
    }

    /// Bind the path the model requested to the canonical object its read
    /// resolved to. A later write through the same request path must resolve
    /// to the same object; a symlink or parent swap is a changed file.
    pub fn record_identity(&self, observed_as: &Path, resolved: &Path) {
        self.identities
            .lock()
            .unwrap()
            .insert(observed_as.to_path_buf(), resolved.to_path_buf());
    }

    /// Whether `observed_as` was previously observed resolving to a different
    /// canonical object than `resolved` now.
    pub fn retargeted(&self, observed_as: &Path, resolved: &Path) -> bool {
        self.identities
            .lock()
            .unwrap()
            .get(observed_as)
            .is_some_and(|previous| previous != resolved)
    }

    /// Drop any fingerprint and path identity for `path`. Call when the file is
    /// deleted, so a file later recreated at the same path is not judged against
    /// the dead one.
    pub fn forget(&self, path: &Path) {
        self.seen.lock().unwrap().remove(path);
        self.metadata.lock().unwrap().remove(path);
        self.observations.lock().unwrap().remove(path);
        self.identities
            .lock()
            .unwrap()
            .retain(|observed_as, target| observed_as != path && target != path);
    }

    /// Classify `path` against what this window observed. The distinction
    /// between [`Staleness::Changed`] and [`Staleness::Unobserved`] is the
    /// difference between "someone edited this" and "this window never read
    /// it"; the writer's refusal must not claim the former for the latter.
    pub fn staleness(&self, path: &Path, current: &[u8]) -> Staleness {
        match self.seen.lock().unwrap().get(path) {
            Some(&known) if known == Self::fingerprint(current) => {
                if let Some(&observed) = self.metadata.lock().unwrap().get(path)
                    && let Some(current) = Self::metadata_token(path)
                    && current != observed
                {
                    return Staleness::Changed;
                }
                Staleness::Unchanged
            }
            Some(_) => Staleness::Changed,
            // Untracked is normally "the agent never claimed to know it".
            // After a restart the observation was lost, not absent: fail
            // closed and require a fresh read before an overwrite.
            None if self.require_observation() => Staleness::Unobserved,
            None => Staleness::Unchanged,
        }
    }
}

#[cfg(unix)]
fn metadata_token_of(meta: &std::fs::Metadata) -> u64 {
    use std::os::unix::fs::PermissionsExt;
    u64::from(meta.permissions().mode() & 0o7777)
}

#[cfg(not(unix))]
fn metadata_token_of(meta: &std::fs::Metadata) -> u64 {
    u64::from(meta.permissions().readonly())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn untracked_file_is_never_stale() {
        let t = FileStateTracker::default();
        assert_eq!(
            t.staleness(Path::new("never/read.rs"), b"anything"),
            Staleness::Unchanged
        );
    }

    #[test]
    fn recorded_file_is_stale_only_when_content_differs() {
        let t = FileStateTracker::default();
        t.record(Path::new("a.rs"), b"one");
        assert_eq!(t.staleness(Path::new("a.rs"), b"one"), Staleness::Unchanged);
        assert_eq!(t.staleness(Path::new("a.rs"), b"two"), Staleness::Changed);
    }

    #[test]
    fn re_recording_clears_staleness() {
        let t = FileStateTracker::default();
        t.record(Path::new("a.rs"), b"one");
        t.record(Path::new("a.rs"), b"two");
        assert_eq!(t.staleness(Path::new("a.rs"), b"two"), Staleness::Unchanged);
    }

    #[test]
    fn precomputed_fingerprints_match_byte_based_tracking() {
        let bytes = b"streamed content\n";
        let fingerprint = FileStateTracker::fingerprint(bytes);
        let tracker = FileStateTracker::default();
        tracker.record_fingerprint(Path::new("a.rs"), fingerprint);
        assert_eq!(
            tracker.staleness(Path::new("a.rs"), bytes),
            Staleness::Unchanged
        );
    }

    #[test]
    fn a_resumed_tracker_reports_an_unobserved_file_not_a_changed_one() {
        let t = FileStateTracker::default();
        t.set_require_observation(true);
        assert_eq!(
            t.staleness(Path::new("a.rs"), b"old bytes"),
            Staleness::Unobserved,
            "an unobserved existing file is an unknown version after resume"
        );
        t.record(Path::new("a.rs"), b"old bytes");
        assert_eq!(
            t.staleness(Path::new("a.rs"), b"old bytes"),
            Staleness::Unchanged
        );
        assert_eq!(
            t.staleness(Path::new("a.rs"), b"new bytes"),
            Staleness::Changed
        );
    }

    #[test]
    fn a_retargeted_request_path_is_reported_as_retargeted() {
        let t = FileStateTracker::default();
        let request = Path::new("/ws/link.rs");
        let target_a = Path::new("/ws/a.rs");
        let target_b = Path::new("/ws/b.rs");
        t.record_identity(request, target_a);
        t.record(target_a, b"same");
        t.record(target_b, b"same");
        assert!(!t.retargeted(request, target_a));
        assert!(t.retargeted(request, target_b));
        assert_eq!(t.staleness(target_b, b"same"), Staleness::Unchanged);
    }

    #[test]
    fn forgetting_the_target_clears_its_identity() {
        let t = FileStateTracker::default();
        let request = Path::new("/ws/link.rs");
        let target = Path::new("/ws/a.rs");
        t.record(request, b"content");
        t.record_identity(request, target);
        t.forget(request);
        assert_eq!(t.staleness(request, b"content"), Staleness::Unchanged);
        assert!(!t.retargeted(request, target));
    }

    #[test]
    fn forgetting_makes_a_path_untracked_again() {
        let t = FileStateTracker::default();
        t.record(Path::new("a.rs"), b"one");
        t.forget(Path::new("a.rs"));
        assert_eq!(
            t.staleness(Path::new("a.rs"), b"totally different"),
            Staleness::Unchanged
        );
    }

    #[test]
    fn read_observations_record_the_version_and_detect_drift() {
        let dir =
            std::env::temp_dir().join(format!("leveler-guard-observation-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.txt");
        std::fs::write(&path, "one\ntwo\nthree\n").unwrap();
        let fingerprint = FileStateTracker::fingerprint(b"one\ntwo\nthree\n");
        let t = FileStateTracker::default();
        t.record_read(&path, fingerprint, 3, 14, 1, 2);
        let observations = t.observations();
        assert_eq!(observations.len(), 1);
        assert_eq!(observations[0].start_line, 1);
        assert_eq!(observations[0].end_line, 2);
        assert_eq!(observations[0].total_lines, 3);
        assert_eq!(
            t.observation_status(&observations[0]),
            FileObservationStatus::Unchanged
        );

        std::fs::write(&path, "one\nchanged\nthree\n").unwrap();
        assert_eq!(
            t.observation_status(&observations[0]),
            FileObservationStatus::Changed,
            "a changed file must invalidate the earlier read version"
        );
        std::fs::remove_file(&path).unwrap();
        assert_eq!(
            t.observation_status(&observations[0]),
            FileObservationStatus::Removed
        );
        t.forget(&path);
        assert!(t.observations().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
