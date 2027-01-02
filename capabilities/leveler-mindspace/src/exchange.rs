//! Atomic candidate publication with displacement verification.
//!
//! The write protocol is deliberately not "compare a hash then rename": it
//! prepares a synced temporary candidate, atomically exchanges it with the
//! target where the platform provides an exchange primitive, then reads the
//! displaced bytes and verifies they equal the expected base hash. If an
//! external editor wrote first, the exchange is reversed so the user's bytes
//! remain at the target and the caller receives `Conflict`.

use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};

use crate::memory_engine::path_safety::{PathSafetyError, read_regular_nofollow, sync_parent_dir};

pub const MAX_EXCHANGE_READ_BYTES: u64 = 16 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WriteOutcome {
    Applied {
        new_hash: String,
        displaced_hash: Option<String>,
    },
    Conflict {
        expected_base: Option<String>,
        actual_hash: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreparedCandidate {
    pub temp_path: PathBuf,
    pub new_hash: String,
    pub bytes_len: usize,
}

#[derive(Debug, thiserror::Error)]
pub enum ExchangeError {
    #[error("path safety error: {0}")]
    Path(#[from] PathSafetyError),
    #[error("candidate hash mismatch: expected {expected}, computed {actual}")]
    HashMismatch { expected: String, actual: String },
    #[error("atomic exchange is not supported on this platform")]
    UnsupportedPlatform,
    #[error("filesystem error at {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error(
        "alternate rollback failed at {path}; displaced bytes remain at {displaced_path}: {reason}"
    )]
    RollbackFailed {
        path: PathBuf,
        displaced_path: PathBuf,
        reason: String,
    },
}

impl ExchangeError {
    fn io(path: &Path, source: std::io::Error) -> Self {
        Self::Io {
            path: path.to_path_buf(),
            source,
        }
    }
}

pub fn hash_bytes(bytes: &[u8]) -> String {
    blake3::hash(bytes).to_hex().to_string()
}

pub fn hash_file_bounded(path: &Path) -> Result<String, ExchangeError> {
    let bytes = read_regular_nofollow(path, MAX_EXCHANGE_READ_BYTES)?;
    Ok(hash_bytes(&bytes))
}

/// Write candidate bytes to a synced temporary file in the target directory.
pub fn prepare_candidate(target: &Path, bytes: &[u8]) -> Result<PreparedCandidate, ExchangeError> {
    let parent = target
        .parent()
        .ok_or_else(|| ExchangeError::Path(PathSafetyError::EscapesScope(target.to_path_buf())))?;
    if !parent.is_dir() {
        return Err(ExchangeError::io(
            parent,
            std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "target parent directory does not exist",
            ),
        ));
    }
    let mut temporary = tempfile::Builder::new()
        .prefix(".mkp-candidate-")
        .tempfile_in(parent)
        .map_err(|source| ExchangeError::io(parent, source))?;
    temporary
        .write_all(bytes)
        .and_then(|()| temporary.as_file().sync_all())
        .map_err(|source| ExchangeError::io(target, source))?;
    let temp_path = temporary
        .into_temp_path()
        .keep()
        .map_err(|error| ExchangeError::io(target, error.error))?;
    Ok(PreparedCandidate {
        temp_path,
        new_hash: hash_bytes(bytes),
        bytes_len: bytes.len(),
    })
}

pub fn discard_prepared(prepared: &PreparedCandidate) {
    let _ = fs::remove_file(&prepared.temp_path);
}

pub fn write_if_base(
    target: &Path,
    base_hash: Option<&str>,
    bytes: &[u8],
) -> Result<WriteOutcome, ExchangeError> {
    let prepared = prepare_candidate(target, bytes)?;
    write_prepared(target, base_hash, &prepared)
}

pub fn write_prepared(
    target: &Path,
    base_hash: Option<&str>,
    prepared: &PreparedCandidate,
) -> Result<WriteOutcome, ExchangeError> {
    // Serialize compare-and-exchange attempts on one path inside this
    // process. The exchange protocol is linearizable per exchange, but two
    // callers that both exchanged before either verified the displaced bytes
    // could otherwise each misclassify a still-revertible chain as a conflict
    // and leave zero winners. Cross-process proposal writers are already
    // serialized by the MindSpace scope lease.
    with_path_write_lock(target, || {
        write_prepared_inner(target, base_hash, prepared, |_| Ok(()))
    })
}

fn with_path_write_lock<T>(target: &Path, write: impl FnOnce() -> T) -> T {
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex, OnceLock};

    static LOCKS: OnceLock<Mutex<HashMap<std::path::PathBuf, Arc<Mutex<()>>>>> = OnceLock::new();
    let key = dunce::canonicalize(target).unwrap_or_else(|_| target.to_path_buf());
    let lock = {
        let mut map = LOCKS
            .get_or_init(|| Mutex::new(HashMap::new()))
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if map.len() > 1024 {
            map.retain(|_, lock| Arc::strong_count(lock) > 1);
        }
        map.entry(key)
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone()
    };
    let _guard = lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    write()
}

fn write_prepared_inner(
    target: &Path,
    base_hash: Option<&str>,
    prepared: &PreparedCandidate,
    before_exchange: impl FnOnce(&Path) -> Result<(), ExchangeError>,
) -> Result<WriteOutcome, ExchangeError> {
    let temp_hash = hash_file_bounded(&prepared.temp_path)?;
    if temp_hash != prepared.new_hash {
        return Err(ExchangeError::HashMismatch {
            expected: prepared.new_hash.clone(),
            actual: temp_hash,
        });
    }

    match base_hash {
        None => write_new(target, prepared),
        Some(base) => {
            // Pre-check: fail fast before touching the target if it is already
            // not the expected base or has disappeared.
            match fs::symlink_metadata(target) {
                Ok(metadata) if metadata.file_type().is_symlink() => {
                    return Err(PathSafetyError::Symlink(target.to_path_buf()).into());
                }
                Ok(metadata) if !metadata.is_file() => {
                    return Err(ExchangeError::Path(PathSafetyError::NotRegularFile(
                        target.to_path_buf(),
                    )));
                }
                Ok(_) => {
                    let actual = hash_file_bounded(target)?;
                    if actual != base {
                        return Ok(WriteOutcome::Conflict {
                            expected_base: Some(base.to_owned()),
                            actual_hash: Some(actual),
                        });
                    }
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    return Ok(WriteOutcome::Conflict {
                        expected_base: Some(base.to_owned()),
                        actual_hash: None,
                    });
                }
                Err(source) => return Err(ExchangeError::io(target, source)),
            }

            before_exchange(target)?;

            exchange_paths(&prepared.temp_path, target)?;

            // The displaced old target now lives at the temporary path.
            let displaced_hash = match hash_file_bounded(&prepared.temp_path) {
                Ok(hash) => hash,
                Err(error) => {
                    // Could not read the displaced bytes. Try to restore the
                    // pre-exchange target; if that also fails keep both paths
                    // and report a critical rollback failure.
                    return match exchange_paths(&prepared.temp_path, target) {
                        Ok(()) => Err(error),
                        Err(rollback) => Err(ExchangeError::RollbackFailed {
                            path: target.to_path_buf(),
                            displaced_path: prepared.temp_path.clone(),
                            reason: format!(
                                "displaced bytes unreadable ({error}); restoring swap failed: {rollback}"
                            ),
                        }),
                    };
                }
            };

            if displaced_hash != base {
                // External editor wrote between our read and the exchange.
                // Reverse the exchange so the user's bytes are back at target.
                return match exchange_paths(&prepared.temp_path, target) {
                    Ok(()) => {
                        let _ = fs::remove_file(&prepared.temp_path);
                        let _ = sync_parent_dir(target);
                        Ok(WriteOutcome::Conflict {
                            expected_base: Some(base.to_owned()),
                            actual_hash: Some(displaced_hash),
                        })
                    }
                    Err(rollback) => Err(ExchangeError::RollbackFailed {
                        path: target.to_path_buf(),
                        displaced_path: prepared.temp_path.clone(),
                        reason: format!(
                            "external content detected (base {base}, displaced {displaced_hash}); restoring swap failed: {rollback}"
                        ),
                    }),
                };
            }

            // Verify what landed at the target is exactly our candidate.
            let landed = hash_file_bounded(target)?;
            if landed != prepared.new_hash {
                // A third party replaced the target after our exchange. The
                // newer external bytes win; do not swap our old base back over
                // them.
                let _ = fs::remove_file(&prepared.temp_path);
                return Ok(WriteOutcome::Conflict {
                    expected_base: Some(base.to_owned()),
                    actual_hash: Some(landed),
                });
            }

            let _ = fs::remove_file(&prepared.temp_path);
            sync_parent_dir(target).map_err(|source| ExchangeError::io(target, source))?;
            Ok(WriteOutcome::Applied {
                new_hash: prepared.new_hash.clone(),
                displaced_hash: Some(displaced_hash),
            })
        }
    }
}

fn write_new(target: &Path, prepared: &PreparedCandidate) -> Result<WriteOutcome, ExchangeError> {
    match fs::symlink_metadata(target) {
        Ok(_) => {
            let actual = hash_file_bounded(target).ok();
            return Ok(WriteOutcome::Conflict {
                expected_base: None,
                actual_hash: actual,
            });
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(source) => return Err(ExchangeError::io(target, source)),
    }

    if let Err(error) = rename_noreplace(&prepared.temp_path, target) {
        if let ExchangeError::Io { source, .. } = &error
            && source.kind() == std::io::ErrorKind::AlreadyExists
        {
            let actual = hash_file_bounded(target).ok();
            return Ok(WriteOutcome::Conflict {
                expected_base: None,
                actual_hash: actual,
            });
        }
        return Err(error);
    }

    let landed = hash_file_bounded(target)?;
    if landed != prepared.new_hash {
        return Ok(WriteOutcome::Conflict {
            expected_base: None,
            actual_hash: Some(landed),
        });
    }
    sync_parent_dir(target).map_err(|source| ExchangeError::io(target, source))?;
    Ok(WriteOutcome::Applied {
        new_hash: prepared.new_hash.clone(),
        displaced_hash: None,
    })
}

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "android"))]
fn exchange_paths(left: &Path, right: &Path) -> Result<(), ExchangeError> {
    use rustix::fs::{CWD, RenameFlags, renameat_with};

    renameat_with(CWD, left, CWD, right, RenameFlags::EXCHANGE).map_err(|errno| {
        let source = std::io::Error::from(errno);
        ExchangeError::io(right, source)
    })
}

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "android"))]
fn rename_noreplace(source: &Path, target: &Path) -> Result<(), ExchangeError> {
    use rustix::fs::{CWD, RenameFlags, renameat_with};

    renameat_with(CWD, source, CWD, target, RenameFlags::NOREPLACE).map_err(|errno| {
        let io = std::io::Error::from(errno);
        if io.kind() == std::io::ErrorKind::AlreadyExists {
            // Caller converts an existing target into Conflict after return;
            // surface a distinguishable error here.
            ExchangeError::io(target, io)
        } else {
            ExchangeError::io(target, io)
        }
    })
}

#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "android")))]
fn exchange_paths(left: &Path, right: &Path) -> Result<(), ExchangeError> {
    // Conservative fallback: move target to a unique sibling, move candidate
    // into place, then move the displaced bytes to the candidate path so the
    // caller's hash verification works identically. Any failure attempts to
    // restore the original target.
    let parent = right
        .parent()
        .ok_or_else(|| ExchangeError::Path(PathSafetyError::EscapesScope(right.to_path_buf())))?;
    let old = unique_sibling(parent, ".mkp-old")?;
    fs::rename(right, &old).map_err(|source| ExchangeError::io(right, source))?;
    if let Err(source) = fs::rename(left, right) {
        let _ = fs::rename(&old, right);
        return Err(ExchangeError::io(right, source));
    }
    if let Err(source) = fs::rename(&old, left) {
        // Best effort: put original content back at target.
        let _ = fs::rename(right, left);
        let _ = fs::rename(&old, right);
        return Err(ExchangeError::io(left, source));
    }
    Ok(())
}

#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "android")))]
fn rename_noreplace(source: &Path, target: &Path) -> Result<(), ExchangeError> {
    match fs::hard_link(source, target) {
        Ok(()) => {
            fs::remove_file(source).map_err(|error| ExchangeError::io(source, error))?;
            Ok(())
        }
        Err(source_error) => Err(ExchangeError::io(target, source_error)),
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "android")))]
fn unique_sibling(parent: &Path, prefix: &str) -> Result<PathBuf, ExchangeError> {
    loop {
        let mut random = [0u8; 8];
        getrandom::getrandom(&mut random)
            .map_err(|error| ExchangeError::io(parent, std::io::Error::other(error.to_string())))?;
        let suffix = random
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        let candidate = parent.join(format!("{prefix}-{suffix}"));
        if fs::symlink_metadata(&candidate).is_err() {
            return Ok(candidate);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn external_write_between_precheck_and_exchange() -> WriteOutcome {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("note.md");
        fs::write(&target, b"base bytes").unwrap();
        let base_hash = hash_bytes(b"base bytes");
        let prepared = prepare_candidate(&target, b"candidate bytes").unwrap();
        let external = b"external editor bytes".to_vec();
        let external_target = target.clone();
        let outcome = write_prepared_inner(&target, Some(&base_hash), &prepared, move |_| {
            fs::write(&external_target, &external)
                .map_err(|error| ExchangeError::io(&external_target, error))
        })
        .unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"external editor bytes");
        outcome
    }

    #[test]
    fn applies_when_base_matches() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("note.md");
        fs::write(&target, b"base").unwrap();
        let base = hash_bytes(b"base");
        let outcome = write_if_base(&target, Some(&base), b"new").unwrap();
        assert_eq!(
            outcome,
            WriteOutcome::Applied {
                new_hash: hash_bytes(b"new"),
                displaced_hash: Some(base),
            }
        );
        assert_eq!(fs::read(&target).unwrap(), b"new");
    }

    #[test]
    fn precheck_mismatch_does_not_touch_target() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("note.md");
        fs::write(&target, b"changed").unwrap();
        let outcome = write_if_base(&target, Some(&hash_bytes(b"old")), b"new").unwrap();
        assert_eq!(
            outcome,
            WriteOutcome::Conflict {
                expected_base: Some(hash_bytes(b"old")),
                actual_hash: Some(hash_bytes(b"changed")),
            }
        );
        assert_eq!(fs::read(&target).unwrap(), b"changed");
    }

    #[test]
    fn post_exchange_displacement_restores_user_bytes() {
        let outcome = external_write_between_precheck_and_exchange();
        assert_eq!(
            outcome,
            WriteOutcome::Conflict {
                expected_base: Some(hash_bytes(b"base bytes")),
                actual_hash: Some(hash_bytes(b"external editor bytes")),
            }
        );
    }

    #[test]
    fn new_file_does_not_overwrite_existing() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("new.md");
        let outcome = write_if_base(&target, None, b"first").unwrap();
        assert!(matches!(
            outcome,
            WriteOutcome::Applied {
                displaced_hash: None,
                ..
            }
        ));
        assert_eq!(fs::read(&target).unwrap(), b"first");

        let conflict = write_if_base(&target, None, b"second").unwrap();
        assert!(matches!(
            conflict,
            WriteOutcome::Conflict {
                expected_base: None,
                ..
            }
        ));
        assert_eq!(fs::read(&target).unwrap(), b"first");
    }

    #[test]
    fn candidate_corruption_is_detected_before_exchange() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("note.md");
        fs::write(&target, b"base").unwrap();
        let mut prepared = prepare_candidate(&target, b"candidate").unwrap();
        fs::write(&prepared.temp_path, b"tampered").unwrap();
        prepared.new_hash = hash_bytes(b"candidate");
        let error = write_prepared(&target, Some(&hash_bytes(b"base")), &prepared).unwrap_err();
        assert!(matches!(error, ExchangeError::HashMismatch { .. }));
        assert_eq!(fs::read(&target).unwrap(), b"base");
    }
}

#[cfg(test)]
mod concurrency_tests {
    use super::*;

    #[test]
    fn concurrent_writers_with_same_base_have_single_winner() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("race.md");
        fs::write(&target, b"base").unwrap();
        let base = hash_bytes(b"base");
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(8));
        let mut handles = Vec::new();
        for index in 0..8u8 {
            let target = target.clone();
            let base = base.clone();
            let barrier = barrier.clone();
            handles.push(std::thread::spawn(move || {
                let candidate = vec![b'a' + index; 16];
                barrier.wait();
                let outcome = write_if_base(&target, Some(&base), &candidate).unwrap();
                (outcome, candidate)
            }));
        }
        let mut winners = Vec::new();
        for handle in handles {
            let (outcome, candidate) = handle.join().unwrap();
            if let WriteOutcome::Applied { .. } = outcome {
                winners.push(candidate);
            } else {
                assert!(
                    matches!(outcome, WriteOutcome::Conflict { .. }),
                    "{outcome:?}"
                );
            }
        }
        assert_eq!(winners.len(), 1, "exactly one writer must win");
        assert_eq!(fs::read(&target).unwrap(), winners[0]);
    }
}
