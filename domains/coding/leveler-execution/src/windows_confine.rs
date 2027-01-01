//! Windows write confinement: the launcher and the write-root leases.
//!
//! CodeLeveler's filesystem model restricts writes and leaves reads alone
//! (see [`crate::WriteScope`]). On Windows the primitive that says exactly
//! that is Mandatory Integrity Control: the child runs at Low integrity, which
//! denies write-up and never denies read-up, and each authorized write root is
//! labelled Low for the life of the command so the child can write there.
//!
//! What MIC gives is narrower than a write allowlist, and the difference is
//! worth stating: a Low child cannot write an object labelled Medium or above,
//! which is every ordinary file on the host. It says nothing about objects that
//! already carry a Low label for reasons of their own. "Authorized roots are
//! writable, ordinary files are not" is the guarantee; "nowhere else" is not.
//!
//! MIC also does not govern deletion: NTFS checks the parent directory's label
//! for delete, so a Low workspace would let the child delete or replace a
//! Medium-labelled `AGENTS.md`. Every existing protected file therefore also
//! carries a delete-sharing fence held by the trusted runtime (`PathGuard`):
//! delete, rename and replace fail with a sharing violation for the command's
//! lifetime, while ordinary business files stay freely writable.
//!
//! Three pieces live here:
//! - [`launcher_path`] finds `leveler-confine.exe`, the argv wrapper that
//!   lowers the token — the Windows counterpart of `sandbox-exec` / `bwrap`.
//! - [`lease_write_roots`] labels the write roots, fences protected files, and
//!   puts their labels back when the command ends.
//! - [`recover_stale_write_roots`] puts them back after a run that never got
//!   to. A lowered label outlives the process that lowered it, so the record
//!   that describes it has to be durable and has to be acted on without
//!   waiting for the same repository to be opened again.
//!
//! The module compiles on every host so its bookkeeping is unit-tested
//! everywhere; the Win32 calls behind it are Windows-only.

use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use leveler_win_confine::IntegrityLabel;
// The audited Win32 boundary also owns the stable filesystem object identity
// used by resource grants. Callers reach it through this module so no other
// crate needs windows-sys.
#[cfg(windows)]
pub use leveler_win_confine::file_object_identity_of_raw_handle;
pub use leveler_win_confine::{FileObjectIdentity, file_identity_supported, file_object_identity};

/// The name of the launcher binary, next to the running executable.
const LAUNCHER_NAME: &str = "leveler-confine.exe";

/// Override for hosts that install the launcher somewhere else.
const LAUNCHER_ENV: &str = "LEVELER_CONFINE_BIN";

/// Absolute path to `leveler-confine.exe`, or `None` when this installation
/// does not carry one.
///
/// Resolution, in order: `LEVELER_CONFINE_BIN`, the directory of the running
/// executable (an installed `leveler.exe` ships the launcher beside it), then
/// its parent (a `cargo test` binary lives in `target/<profile>/deps`, one
/// level below where Cargo puts workspace binaries).
pub fn launcher_path() -> Option<&'static Path> {
    static RESOLVED: OnceLock<Option<PathBuf>> = OnceLock::new();
    RESOLVED.get_or_init(resolve_launcher).as_deref()
}

fn resolve_launcher() -> Option<PathBuf> {
    if let Some(configured) = std::env::var_os(LAUNCHER_ENV) {
        let configured = PathBuf::from(configured);
        return configured.is_file().then_some(configured);
    }
    let executable = std::env::current_exe().ok()?;
    let mut directory = executable.parent();
    // The executable's own directory, then one level up. Two candidates is the
    // whole search: further up is someone else's `target/`, not ours.
    for _ in 0..2 {
        let candidate = directory?.join(LAUNCHER_NAME);
        if candidate.is_file() {
            return Some(candidate);
        }
        directory = directory?.parent();
    }
    None
}

/// The label a lease wants on a path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DesiredLabel {
    /// A writable root: the confined child may write here.
    Low,
    /// A protected policy path inside a writable root: the child must not
    /// write here even though the surrounding root is writable.
    Medium,
}

/// A held claim on one write root: how many commands in this process are
/// writing under it, and the OS lease that keeps the label alive across
/// processes.
#[derive(Debug)]
struct Held {
    count: usize,
    label: DesiredLabel,
    /// The record this lease owns, so recovery can skip a live root.
    record: Option<PathBuf>,
    /// Shared OS lock on the record's lease file, held until this process no
    /// longer writes under the root. Multiple commands — in this process or in
    /// another CodeLeveler process such as the Execution Host — share the same
    /// label and each hold a shared lock. Only the last holder restores.
    _lease: Option<File>,
}

fn held() -> &'static Mutex<HashMap<String, Held>> {
    static HELD: OnceLock<Mutex<HashMap<String, Held>>> = OnceLock::new();
    HELD.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Whether this process still owns the record. Recovery must not treat a live
/// lease as a crash leftover, whatever the host's advisory-lock semantics are.
fn record_is_held(record: &Path) -> bool {
    held()
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .values()
        .any(|entry| entry.record.as_deref() == Some(record))
}

fn root_key(root: &Path) -> String {
    root.canonicalize()
        .unwrap_or_else(|_| root.to_path_buf())
        .to_string_lossy()
        .to_ascii_lowercase()
}

/// One root this lease lowered, and the record that says how to put it back.
/// The record path is kept rather than recomputed: it is derived from the
/// canonical path, and a root deleted mid-command no longer canonicalizes to
/// the same thing.
#[derive(Debug)]
struct LeasedRoot {
    root: PathBuf,
    record: PathBuf,
}

/// Labels released when the command that claimed them ends. Held by the
/// spawned [`crate::command::ManagedProcess`], so a background task keeps its
/// write roots writable for exactly as long as it runs.
#[derive(Debug)]
pub struct WriteRootLease {
    roots: Vec<LeasedRoot>,
    /// Delete-sharing fences on every existing protected file (and the files
    /// inside a protected directory). MIC denies write-up but does not govern
    /// deletion, so without these a Low child could delete or replace a
    /// Medium-labelled `AGENTS.md`. Dropped with the command.
    #[cfg(windows)]
    _guards: Vec<leveler_win_confine::PathGuard>,
}

impl Drop for WriteRootLease {
    fn drop(&mut self) {
        for leased in std::mem::take(&mut self.roots) {
            if let Err(error) = release_root(&leased.root, &leased.record) {
                tracing::warn!(
                    %error,
                    root = %leased.root.display(),
                    "failed to restore a write root's integrity label"
                );
            }
        }
    }
}

/// Label every root in `roots` Low so a Low-integrity child may write there.
/// Fails closed: if any root cannot be labelled, the ones already taken are
/// released and the command does not run.
///
/// Only the user's own roots are restored afterwards. CodeLeveler's private
/// scratch and per-workspace tool cache exist to be written by confined
/// commands and nothing else, so they keep their label — relabelling a Cargo
/// registry twice per command would cost far more than it protects.
///
/// `protected` names policy paths inside those roots (`.git`, agent/skill
/// definitions, `AGENTS.md`). They exist under the Low-labelled root, so the
/// child could write them unless they are explicitly labelled Medium after the
/// root. Only an existing path can carry a label; a policy path created after
/// admission is not covered by this backend.
pub fn lease_write_roots(
    environment: &leveler_core::EnvSnapshot,
    roots: &[PathBuf],
    protected: &[PathBuf],
) -> io::Result<WriteRootLease> {
    let records = records_dir(environment);
    std::fs::create_dir_all(&records)?;
    // Nothing in this process holds a lease yet the first time through, so
    // recovery never races an active one. A failure here fails the command
    // rather than running it over label state we could not put straight.
    ensure_recovered(&records)?;

    let home = leveler_core::LevelerHome::resolve(environment);
    let mut lease = WriteRootLease {
        roots: Vec::new(),
        #[cfg(windows)]
        _guards: Vec::new(),
    };
    for root in roots {
        // A root CodeLeveler owns is never restored, so it needs no record —
        // and a record for it would tell recovery to undo a label that is
        // supposed to stay.
        let restorable = !is_leveler_owned(root, home.root());
        let record = acquire(root, &records, restorable, DesiredLabel::Low)?;
        if let Some(record) = record {
            lease.roots.push(LeasedRoot {
                root: root.clone(),
                record,
            });
        }
    }
    for path in protected {
        if !path.exists() {
            continue;
        }
        #[cfg(windows)]
        guard_protected_tree(path, &mut lease._guards)?;
        let restorable = !is_leveler_owned(path, home.root());
        let record = acquire(path, &records, restorable, DesiredLabel::Medium)?;
        if let Some(record) = record {
            lease.roots.push(LeasedRoot {
                root: path.clone(),
                record,
            });
        }
    }
    Ok(lease)
}

/// Fence every existing file a protected path covers against delete, rename
/// and replace. A directory handle alone does not stop NTFS from renaming the
/// directory; a fenced file inside does, so the walk fences files (and the
/// directory handle for completeness).
///
/// `.git` is walked one level only: its internals number in the thousands and
/// its top-level files (`HEAD`, refs, index) are what make a rename/deletion
/// visible as a repository-integrity violation. Definition directories are
/// small and are walked fully.
#[cfg(windows)]
fn guard_protected_tree(
    path: &Path,
    guards: &mut Vec<leveler_win_confine::PathGuard>,
) -> io::Result<()> {
    let metadata = std::fs::symlink_metadata(path)?;
    if metadata.file_type().is_symlink() {
        // The link itself is not policy content; the object it reaches is
        // fenced at its own path when that path is protected.
        return Ok(());
    }
    if metadata.is_file() {
        guards.push(leveler_win_confine::guard_path(path).map_err(|error| {
            io::Error::new(
                error.kind(),
                format!(
                    "cannot fence protected file {} against delete/rename: {error}",
                    path.display()
                ),
            )
        })?);
        return Ok(());
    }
    if metadata.is_dir() {
        // The directory handle does not itself block a rename, but it pins the
        // object while the walk runs and makes the intent explicit.
        guards.push(leveler_win_confine::guard_path(path)?);
        let depth_limit = if path
            .file_name()
            .is_some_and(|name| name.eq_ignore_ascii_case(".git"))
        {
            1
        } else {
            usize::MAX
        };
        guard_directory_files(path, 0, depth_limit, guards)?;
    }
    Ok(())
}

#[cfg(windows)]
fn guard_directory_files(
    directory: &Path,
    depth: usize,
    depth_limit: usize,
    guards: &mut Vec<leveler_win_confine::PathGuard>,
) -> io::Result<()> {
    if depth >= depth_limit {
        return Ok(());
    }
    let entries = match std::fs::read_dir(directory) {
        Ok(entries) => entries,
        // A protected path that exists but cannot be listed is not silently
        // left unfenced: the caller must see the failure.
        Err(error) => {
            return Err(io::Error::new(
                error.kind(),
                format!(
                    "cannot enumerate protected directory {}: {error}",
                    directory.display()
                ),
            ));
        }
    };
    for entry in entries {
        let entry = entry?;
        let file_type = entry.file_type()?;
        if file_type.is_symlink() {
            continue;
        }
        if file_type.is_dir() {
            guard_directory_files(&entry.path(), depth + 1, depth_limit, guards)?;
        } else if file_type.is_file() {
            guards.push(
                leveler_win_confine::guard_path(&entry.path()).map_err(|error| {
                    io::Error::new(
                        error.kind(),
                        format!(
                            "cannot fence protected file {} against delete/rename: {error}",
                            entry.path().display()
                        ),
                    )
                })?,
            );
        }
    }
    Ok(())
}

/// Whether `root` is one of CodeLeveler's own directories rather than the
/// user's. Compared component-wise on the normalized keys, so a symlinked or
/// differently-cased home matches and `<home>-old` does not.
fn is_leveler_owned(root: &Path, home: &Path) -> bool {
    Path::new(&root_key(root)).starts_with(Path::new(&root_key(home)))
}

/// Where a root's pre-label state is parked while it is labelled. Not in the
/// workspace: a residue file the agent can edit is not a record of anything,
/// and a repo is not our scratch space.
fn records_dir(environment: &leveler_core::EnvSnapshot) -> PathBuf {
    leveler_core::LevelerHome::resolve(environment)
        .run_dir()
        .join("windows-write-roots")
}

fn record_path(records: &Path, root: &Path) -> PathBuf {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(root_key(root).as_bytes());
    let name: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
    records.join(format!("{name}.label"))
}

/// The sidecars a live lease locks. Their names match the record's hash, so
/// recovery can ask "is anyone still using the label this record describes?"
/// without reading the record first. The files are intentionally left behind
/// after the lease: removing one would let a new lease recreate an unlocked
/// file while a recovery pass was still opening the old one.
///
/// `.meta` serializes acquisition, release and recovery for this record. It is
/// taken for a short critical section only — never for the command's lifetime.
/// `.lease` is held **shared** by every live command, from any process, and is
/// probed exclusively to prove that none remains.
fn sidecar_path_for_record(record: &Path, suffix: &str) -> PathBuf {
    let mut name = record
        .file_name()
        .map(std::ffi::OsStr::to_os_string)
        .unwrap_or_default();
    name.push(suffix);
    record.with_file_name(name)
}

fn meta_path_for_record(record: &Path) -> PathBuf {
    sidecar_path_for_record(record, ".meta")
}

fn lease_path_for_record(record: &Path) -> PathBuf {
    sidecar_path_for_record(record, ".lease")
}

fn open_lock_file(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(path)
}

/// Windows reports a held byte-range lock as ERROR_LOCK_VIOLATION (33) rather
/// than WouldBlock; fs2 surfaces the raw error there. Both mean the same thing.
fn lock_is_busy(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::WouldBlock || error.raw_os_error() == Some(33)
}

/// Whether this handle now holds an exclusive lock; `false` means a live
/// shared or exclusive holder exists.
fn try_lock_exclusive(file: &File) -> io::Result<bool> {
    match fs2::FileExt::try_lock_exclusive(file) {
        Ok(()) => Ok(true),
        Err(error) if lock_is_busy(&error) => Ok(false),
        Err(error) => Err(error),
    }
}

/// Whether this handle now holds a shared lock; `false` means an exclusive
/// holder (an acquisition or restore critical section) is active.
fn try_lock_shared(file: &File) -> io::Result<bool> {
    match fs2::FileExt::try_lock_shared(file) {
        Ok(()) => Ok(true),
        Err(error) if lock_is_busy(&error) => Ok(false),
        Err(error) => Err(error),
    }
}

fn unlock(file: &File) -> io::Result<()> {
    fs2::FileExt::unlock(file)
}

fn label_matches(label: &IntegrityLabel, desired: DesiredLabel) -> bool {
    match desired {
        DesiredLabel::Low => label.is_low(),
        DesiredLabel::Medium => matches!(
            label,
            IntegrityLabel::Explicit { sid, .. }
                if sid.as_str() == leveler_win_confine::MEDIUM_INTEGRITY_SID
        ),
    }
}

fn apply_desired_label(path: &Path, label: DesiredLabel) -> io::Result<()> {
    match label {
        DesiredLabel::Low => leveler_win_confine::apply_low_integrity_label(path).map(|_| ()),
        DesiredLabel::Medium => leveler_win_confine::apply_medium_integrity_label(path).map(|_| ()),
    }
}

fn lease_conflict(path: &Path) -> io::Error {
    io::Error::new(
        io::ErrorKind::WouldBlock,
        format!(
            "Windows write-root lease for {} changed while this command was being admitted; \
             refusing to run over it",
            path.display()
        ),
    )
}

/// Claim `path`. Returns the record that describes how to put its label back,
/// or `None` when this path is not one we ever restore.
///
/// Commands in different processes share one label state: while any live lease
/// holds the root, a newcomer joins it (its label must already be the desired
/// one) instead of relabelling. Only the last participant restores the
/// recorded label. This is what lets a foreground command keep running while
/// the Execution Host owns a long-lived background task in the same workspace.
///
/// The record is durable **before** the label moves. The other order would
/// leave a lowered root with nothing on disk saying what it used to be, which
/// is precisely the state no later run could repair.
fn acquire(
    path: &Path,
    records: &Path,
    restorable: bool,
    label: DesiredLabel,
) -> io::Result<Option<PathBuf>> {
    let key = root_key(path);
    let mut map = held().lock().unwrap_or_else(|poison| poison.into_inner());
    if let Some(entry) = map.get_mut(&key) {
        // A path cannot be both a writable root and a protected path in one
        // process generation: the second claim would silently keep the first
        // label. Refuse instead of pretending the stronger boundary applied.
        if entry.label != label {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "{} is already leased with a different integrity label; \
                     refusing to overlap a writable root and a protected path",
                    path.display()
                ),
            ));
        }
        entry.count += 1;
        return Ok(entry.record.clone());
    }
    let Some(record) = (restorable).then(|| record_path(records, path)) else {
        // CodeLeveler-owned paths are never restored; applying the label is
        // idempotent across processes and needs no record or lease.
        apply_desired_label(path, label)?;
        map.insert(
            key,
            Held {
                count: 1,
                label,
                record: None,
                _lease: None,
            },
        );
        return Ok(None);
    };
    // A short critical section decides between "first participant" (snapshot,
    // record, relabel) and "join a live participant" (verify the label).
    let meta = open_lock_file(&meta_path_for_record(&record))?;
    fs2::FileExt::lock_exclusive(&meta)?;
    let result = (|| {
        let lease = open_lock_file(&lease_path_for_record(&record))?;
        if try_lock_exclusive(&lease)? {
            // No live participant in any process. Any record still here is a
            // crash leftover: put its label back before lowering the path.
            recover_one_locked(&record)?;
            let previous = leveler_win_confine::integrity_label(path)?;
            write_record(&record, &Record::new(path, previous))?;
            apply_desired_label(path, label)?;
            // Keep the lock as a *shared* lease for this command.
            unlock(&lease)?;
            if !try_lock_shared(&lease)? {
                return Err(lease_conflict(path));
            }
            Ok((record.clone(), Some(lease)))
        } else {
            // A live participant exists. Its label is the one this command
            // must run under; a different state means the lease and the
            // filesystem disagree, which is never guessed at.
            let current = leveler_win_confine::integrity_label(path)?;
            if !label_matches(&current, label) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!(
                        "{} is held by a live write-root lease with label {current:?}, \
                         not the requested {label:?}; refusing to run over it",
                        path.display()
                    ),
                ));
            }
            if !try_lock_shared(&lease)? {
                return Err(lease_conflict(path));
            }
            Ok((record.clone(), Some(lease)))
        }
    })();
    let unlock_result = unlock(&meta);
    let (record, lease) = match result {
        Ok(value) => value,
        Err(error) => {
            let _ = unlock_result;
            return Err(error);
        }
    };
    unlock_result?;
    map.insert(
        key,
        Held {
            count: 1,
            label,
            record: Some(record.clone()),
            _lease: lease,
        },
    );
    Ok(Some(record))
}

fn release_root(root: &Path, record: &Path) -> io::Result<()> {
    let key = root_key(root);
    let mut map = held().lock().unwrap_or_else(|poison| poison.into_inner());
    let Some(entry) = map.get_mut(&key) else {
        return Ok(());
    };
    entry.count -= 1;
    if entry.count > 0 {
        return Ok(());
    }
    // Keep the map lock until the shared lease is gone, so a new lease in this
    // process cannot race the release decision.
    let mut entry = map.remove(&key).expect("the held entry was just checked");
    let Some(lease) = entry._lease.take() else {
        return Ok(());
    };
    debug_assert!(
        entry.record.as_deref() == Some(record),
        "release must name the record the lease was taken for"
    );
    let meta = open_lock_file(&meta_path_for_record(record))?;
    fs2::FileExt::lock_exclusive(&meta)?;
    // Drop this process's shared claim, then ask the file whether anyone else
    // still holds one. Only the last leaver restores the recorded label.
    drop(lease);
    let restore = (|| {
        let probe = open_lock_file(&lease_path_for_record(record))?;
        if !try_lock_exclusive(&probe)? {
            // Another live command still needs the root's label.
            return Ok(());
        }
        recover_one_locked(record)?;
        unlock(&probe)
    })();
    let unlock_result = unlock(&meta);
    restore.and(unlock_result)
}

/// One thing recovery has to do to converge a leftover record.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Recovery {
    /// The root is still there: put its label back, then drop the record.
    Restore { record: PathBuf, entry: Record },
    /// The root is gone. There is no label left to restore and no object to
    /// restore it onto, so the record has outlived what it described.
    Forget { record: PathBuf },
}

/// Whether `text` is a record in the shape that came before [`Record`]: a bare
/// label and nothing else. Deliberately exact, so a corrupt record cannot pass
/// for one and be thrown away.
fn is_record_without_a_root(text: &str) -> bool {
    let mut lines = text.lines().filter(|line| !line.trim().is_empty());
    let Some(only) = lines.next() else {
        return false;
    };
    if lines.next().is_some() {
        return false;
    }
    let mut parts = only.split_whitespace();
    match parts.next() {
        Some("inherited") => parts.next().is_none(),
        Some("explicit") => {
            let sid = parts.next().is_some_and(|sid| sid.starts_with("S-"));
            let flags = parts.next().is_some_and(|part| part.parse::<u8>().is_ok());
            let mask = parts.next().is_some_and(|part| part.parse::<u32>().is_ok());
            sid && flags && mask && parts.next().is_none()
        }
        _ => false,
    }
}

/// Recovery stops rather than inventing a label for a record it cannot read:
/// the file says a root was lowered, and guessing what it used to be would
/// write an integrity level onto a user's directory that nobody ever chose.
fn unreadable_records(paths: &[PathBuf]) -> io::Error {
    let names: Vec<String> = paths
        .iter()
        .map(|path| path.display().to_string())
        .collect();
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!(
            "cannot read {} Windows write-root recovery record(s), so the integrity \
             label they describe cannot be put back and confined execution is refused. \
             Inspect and remove them once the roots they name are known to be correct: {}",
            names.len(),
            names.join(", ")
        ),
    )
}

/// Decide what one record needs, without touching a label.
///
/// `None` means the record is unreadable or corrupt. A record from the build
/// that wrote no root path is dropped rather than refused: it cannot name a
/// directory, so no label could be restored from it.
fn plan_record(path: &Path, text: &str) -> Option<Recovery> {
    match Record::decode(text) {
        Some(entry) => {
            let gone = matches!(entry.root.try_exists(), Ok(false));
            Some(if gone {
                Recovery::Forget {
                    record: path.to_path_buf(),
                }
            } else {
                Recovery::Restore {
                    record: path.to_path_buf(),
                    entry,
                }
            })
        }
        None if is_record_without_a_root(text) => Some(Recovery::Forget {
            record: path.to_path_buf(),
        }),
        None => None,
    }
}

/// Apply one planned recovery step. The record is removed only after the label
/// is actually back, so an interrupted pass repeats rather than forgets.
fn apply_recovery(step: Recovery) -> io::Result<()> {
    match step {
        Recovery::Forget { record } => {
            let _ = std::fs::remove_file(record);
            Ok(())
        }
        Recovery::Restore { record, entry } => {
            match leveler_win_confine::restore_integrity_label(&entry.root, &entry.previous) {
                Ok(()) => {
                    let _ = std::fs::remove_file(&record);
                    Ok(())
                }
                // The root disappeared between planning and restoring: there
                // is nothing left to put a label on.
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    let _ = std::fs::remove_file(&record);
                    Ok(())
                }
                Err(error) => Err(error),
            }
        }
    }
}

/// Recover one record whose guard this process already owns. Stale records
/// found at lease time take this path after `ensure_recovered` skipped them
/// while another process was still alive.
fn recover_one_locked(record: &Path) -> io::Result<()> {
    let text = match std::fs::read_to_string(record) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    let Some(step) = plan_record(record, &text) else {
        return Err(unreadable_records(&[record.to_path_buf()]));
    };
    apply_recovery(step)
}

/// Decide what every leftover record needs, without touching a label.
///
/// Pure enough to test on any host: the Win32 calls are in
/// [`recover_stale_write_roots`], which applies what this returns.
#[cfg(test)]
fn plan_recovery(records: &Path) -> io::Result<Vec<Recovery>> {
    let entries = match std::fs::read_dir(records) {
        Ok(entries) => entries,
        // Nothing has ever been lowered on this host.
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let mut plan = Vec::new();
    let mut unreadable = Vec::new();
    for entry in entries {
        let path = entry?.path();
        if path
            .extension()
            .is_none_or(|extension| extension != "label")
        {
            continue;
        }
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            // A record we cannot even read is as opaque as one we cannot parse.
            Err(_) => {
                unreadable.push(path);
                continue;
            }
        };
        match plan_record(&path, &text) {
            Some(step) => plan.push(step),
            None => unreadable.push(path),
        }
    }
    if !unreadable.is_empty() {
        return Err(unreadable_records(&unreadable));
    }
    plan.sort_by(|left, right| record_of(left).cmp(record_of(right)));
    Ok(plan)
}

#[cfg(test)]
fn record_of(recovery: &Recovery) -> &Path {
    match recovery {
        Recovery::Restore { record, .. } | Recovery::Forget { record } => record,
    }
}

/// Put back every write root a previous run lowered and never restored.
///
/// A run killed between lowering a root and restoring it leaves the root Low
/// and its record on disk. Both outlive the process, so this reads the records
/// rather than waiting for the same root to be leased again — a repository the
/// user never opens in CodeLeveler again would otherwise stay Low forever.
///
/// Idempotent by construction. Restoring a label that is already the recorded
/// one writes the same label; the record is removed only once the restore has
/// actually succeeded, so a run interrupted between the two simply repeats the
/// restore next time.
///
/// Off Windows there are no integrity labels to put back and this does
/// nothing.
pub fn recover_stale_write_roots(environment: &leveler_core::EnvSnapshot) -> io::Result<()> {
    #[cfg(windows)]
    leveler_win_confine::appcontainer::recover_stale_grants()?;
    recover_records(&records_dir(environment))
}

fn recover_records(records: &Path) -> io::Result<()> {
    if !cfg!(windows) {
        return Ok(());
    }
    let entries = match std::fs::read_dir(records) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    let mut paths: Vec<PathBuf> = Vec::new();
    for entry in entries {
        let path = entry?.path();
        if path
            .extension()
            .is_some_and(|extension| extension == "label")
        {
            paths.push(path);
        }
    }
    paths.sort();

    let mut failures: Vec<String> = Vec::new();
    let mut unreadable: Vec<PathBuf> = Vec::new();
    for path in paths {
        // A live lease in this process is never stale, even if the host's
        // file-lock implementation lets a second handle lock its lease.
        if record_is_held(&path) {
            continue;
        }
        // Acquisition, release and recovery all serialize on `.meta`. Hold it
        // (and the exclusive lease proof) until the label is restored, so no
        // participant can join between the proof and the restore.
        let meta = match open_lock_file(&meta_path_for_record(&path)) {
            Ok(file) => file,
            Err(error) => {
                failures.push(format!("{}: {error}", path.display()));
                continue;
            }
        };
        if let Err(error) = fs2::FileExt::lock_exclusive(&meta) {
            failures.push(format!("{}: {error}", path.display()));
            continue;
        }
        let mut probe = None;
        let mut failure: Option<String> = None;
        match open_lock_file(&lease_path_for_record(&path))
            .and_then(|file| try_lock_exclusive(&file).map(|locked| (file, locked)))
        {
            Ok((file, true)) => probe = Some(file),
            Ok((_file, false)) => {
                // A live participant keeps the label and record where they are.
            }
            Err(error) => failure = Some(format!("{}: {error}", path.display())),
        }
        if probe.is_some() {
            match std::fs::read_to_string(&path) {
                Ok(text) => match plan_record(&path, &text) {
                    Some(step) => {
                        let root = match &step {
                            Recovery::Restore { entry, .. } => {
                                Some(entry.root.display().to_string())
                            }
                            Recovery::Forget { .. } => None,
                        };
                        if let Err(error) = apply_recovery(step)
                            && let Some(root) = root
                        {
                            failures.push(format!("{root}: {error}"));
                        }
                    }
                    None => unreadable.push(path.clone()),
                },
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(_) => unreadable.push(path.clone()),
            }
        }
        if let Some(failure) = failure {
            failures.push(failure);
        }
        if let Some(probe) = probe.as_ref() {
            let _ = unlock(probe);
        }
        if let Err(error) = unlock(&meta) {
            failures.push(format!("{}: {error}", path.display()));
        }
    }
    if !unreadable.is_empty() {
        return Err(unreadable_records(&unreadable));
    }
    if failures.is_empty() {
        return Ok(());
    }
    Err(io::Error::other(format!(
        "could not restore the integrity label of {} Windows write root(s) a previous \
         run left lowered; their records are kept for the next attempt: {}",
        failures.len(),
        failures.join(", ")
    )))
}

/// Run recovery once per process, before the first write root is leased.
///
/// A failure is not cached: the next confined command tries again, and until
/// one succeeds every confined command is refused. Windows confined execution
/// is what becomes unavailable, not the whole product — but it never proceeds
/// while stale label state is still out there unaccounted for.
fn ensure_recovered(records: &Path) -> io::Result<()> {
    static DONE: OnceLock<Mutex<bool>> = OnceLock::new();
    let gate = DONE.get_or_init(|| Mutex::new(false));
    let mut done = gate.lock().unwrap_or_else(|poison| poison.into_inner());
    if *done {
        return Ok(());
    }
    recover_records(records)?;
    *done = true;
    Ok(())
}

/// What one lowered write root needs for someone else to put it back.
///
/// The root's own path is in the file rather than only in its name: recovery
/// has to work from the records alone, without being told which repository to
/// look at.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Record {
    root: PathBuf,
    previous: IntegrityLabel,
}

/// Bumped only if the fields change meaning. A record this run cannot read is
/// never guessed at — see [`read_record`].
const RECORD_VERSION: &str = "leveler-write-root 1";

impl Record {
    fn new(root: &Path, previous: IntegrityLabel) -> Self {
        Self {
            // The canonical spelling, so recovery restores the same object
            // whatever spelling the caller used. Not lowercased: NTFS keeps
            // case, and a record is evidence, not a lookup key.
            root: root.canonicalize().unwrap_or_else(|_| root.to_path_buf()),
            previous,
        }
    }

    fn encode(&self) -> String {
        let label = match &self.previous {
            IntegrityLabel::Inherited => "inherited".to_string(),
            IntegrityLabel::Explicit {
                sid,
                ace_flags,
                mask,
            } => format!("explicit {sid} {ace_flags} {mask}"),
        };
        // `root` last and to end-of-line: a Windows path may hold spaces, and
        // it may not hold a newline.
        format!(
            "{RECORD_VERSION}\nlabel {label}\nroot {}\n",
            self.root.display()
        )
    }

    fn decode(text: &str) -> Option<Self> {
        let mut lines = text.lines();
        if lines.next()?.trim_end() != RECORD_VERSION {
            return None;
        }
        let previous = match lines.next()?.trim_end().strip_prefix("label ")? {
            "inherited" => IntegrityLabel::Inherited,
            explicit => {
                let mut parts = explicit.strip_prefix("explicit ")?.split_whitespace();
                IntegrityLabel::Explicit {
                    sid: parts.next()?.to_string(),
                    ace_flags: parts.next()?.parse().ok()?,
                    mask: parts.next()?.parse().ok()?,
                }
            }
        };
        let root = lines.next()?.trim_end().strip_prefix("root ")?;
        if root.is_empty() {
            return None;
        }
        Some(Self {
            root: PathBuf::from(root),
            previous,
        })
    }
}

/// Write a record and get it onto the disk before returning. Without the sync
/// the label can be lowered while the record that undoes it is still only in a
/// cache, which is the one ordering this whole mechanism exists to prevent.
fn write_record(path: &Path, record: &Record) -> io::Result<()> {
    let mut file = std::fs::File::create(path)?;
    file.write_all(record.encode().as_bytes())?;
    file.sync_all()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(root: &str, previous: IntegrityLabel) -> Record {
        Record {
            root: PathBuf::from(root),
            previous,
        }
    }

    #[test]
    fn a_record_survives_its_round_trip_with_the_root_it_describes() {
        for entry in [
            record("/repo", IntegrityLabel::Inherited),
            record(
                r"C:\Users\me\a project",
                IntegrityLabel::Explicit {
                    sid: "S-1-16-4096".to_string(),
                    ace_flags: 3,
                    mask: 1,
                },
            ),
        ] {
            let encoded = entry.encode();
            assert_eq!(Record::decode(&encoded), Some(entry), "{encoded}");
        }
    }

    /// The root has to come out of the record itself. Recovery runs from the
    /// records alone — nobody tells it which repository to look at.
    #[test]
    fn a_record_carries_the_root_it_describes() {
        let entry = record(r"C:\Users\me\proj", IntegrityLabel::Inherited);
        assert!(entry.encode().contains(r"C:\Users\me\proj"));
        assert_eq!(Record::decode(&entry.encode()).unwrap().root, entry.root);
    }

    #[test]
    fn a_record_this_run_cannot_read_decodes_to_nothing_rather_than_a_guess() {
        for text in [
            "",
            "something-else",
            // A previous format, with no version line.
            "explicit S-1-16-4096 3 1",
            // A version this build does not know.
            "leveler-write-root 99\nlabel inherited\nroot /repo\n",
            // Truncated mid-write.
            "leveler-write-root 1\nlabel inheri",
            // Label present, root missing.
            "leveler-write-root 1\nlabel inherited\n",
            // Root line present but empty.
            "leveler-write-root 1\nlabel inherited\nroot \n",
            // An explicit label missing its mask.
            "leveler-write-root 1\nlabel explicit S-1-16-4096 3\nroot /repo\n",
        ] {
            assert_eq!(Record::decode(text), None, "{text:?}");
        }
    }

    #[test]
    fn only_the_users_own_roots_are_restored() {
        let home = Path::new("/leveler-home");
        assert!(is_leveler_owned(
            Path::new("/leveler-home/cache/tools/abc"),
            home
        ));
        assert!(is_leveler_owned(Path::new("/leveler-home"), home));
        assert!(!is_leveler_owned(Path::new("/Users/me/project"), home));
        // A sibling that merely starts with the same characters is not inside.
        assert!(!is_leveler_owned(Path::new("/leveler-home-old"), home));
    }

    #[test]
    fn each_root_gets_its_own_record_file() {
        let records = Path::new("/records");
        let one = record_path(records, Path::new("/a"));
        let two = record_path(records, Path::new("/b"));
        assert_ne!(one, two);
        assert_eq!(one.parent(), Some(records));
        assert!(
            one.extension()
                .is_some_and(|extension| extension == "label"),
            "{one:?}"
        );
    }

    fn records_dir_with(files: &[(&str, &str)]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("records dir");
        for (name, body) in files {
            std::fs::write(dir.path().join(name), body).expect("write record");
        }
        dir
    }

    /// C3, the case this whole mechanism exists for: a run died with the root
    /// still lowered, and the record is all that is left of what it was.
    #[test]
    fn a_leftover_record_for_a_live_root_plans_a_restore() {
        let root = tempfile::tempdir().expect("root");
        let entry = Record {
            root: root.path().to_path_buf(),
            previous: IntegrityLabel::Inherited,
        };
        let records = records_dir_with(&[("a.label", &entry.encode())]);

        let plan = plan_recovery(records.path()).expect("scan");
        assert_eq!(plan.len(), 1);
        match &plan[0] {
            Recovery::Restore {
                entry: planned,
                record,
            } => {
                assert_eq!(planned, &entry);
                assert_eq!(record, &records.path().join("a.label"));
            }
            other => panic!("expected a restore, got {other:?}"),
        }
    }

    /// C4 and the repeat case: once the root is gone there is no label left to
    /// put back, and the record has outlived what it described.
    #[test]
    fn a_record_for_a_root_that_no_longer_exists_is_forgotten() {
        let missing = tempfile::tempdir().expect("root");
        let path = missing.path().to_path_buf();
        drop(missing);
        let entry = Record {
            root: path,
            previous: IntegrityLabel::Inherited,
        };
        let records = records_dir_with(&[("a.label", &entry.encode())]);

        let plan = plan_recovery(records.path()).expect("scan");
        assert!(
            matches!(plan.as_slice(), [Recovery::Forget { .. }]),
            "{plan:?}"
        );
    }

    /// R5. Recovery refuses rather than writing an integrity level onto a
    /// user's directory that nobody chose, and it names the file to look at.
    #[test]
    fn an_unreadable_record_refuses_instead_of_guessing_a_label() {
        let records = records_dir_with(&[("broken.label", "not a record at all")]);
        let message = plan_recovery(records.path())
            .expect_err("must not plan anything")
            .to_string();
        assert!(message.contains("broken.label"), "{message}");
        assert!(
            message.to_lowercase().contains("refused"),
            "the refusal must say confined execution is refused: {message}"
        );
        // And the record stays, so a human can still see what was lowered.
        assert!(records.path().join("broken.label").is_file());
    }

    /// One bad record does not get lost behind a good one, whichever order the
    /// directory hands them back in.
    #[test]
    fn one_unreadable_record_refuses_the_whole_pass() {
        let root = tempfile::tempdir().expect("root");
        let good = Record {
            root: root.path().to_path_buf(),
            previous: IntegrityLabel::Inherited,
        };
        let records = records_dir_with(&[("a.label", &good.encode()), ("b.label", "garbage")]);
        assert!(
            plan_recovery(records.path()).is_err(),
            "a readable sibling must not excuse an unreadable record"
        );
    }

    /// The build before this one wrote a label with no root in it. Recovery
    /// cannot act on that, and refusing over it would lock confined execution
    /// out on every machine that ran the previous build.
    #[test]
    fn a_record_from_the_previous_format_is_dropped_rather_than_refused() {
        for legacy in ["inherited\n", "explicit S-1-16-4096 3 1\n"] {
            let records = records_dir_with(&[("old.label", legacy)]);
            let plan = plan_recovery(records.path())
                .unwrap_or_else(|error| panic!("{legacy:?} must not refuse: {error}"));
            assert!(
                matches!(plan.as_slice(), [Recovery::Forget { .. }]),
                "{legacy:?} -> {plan:?}"
            );
        }
    }

    /// And the allowance is exact: garbage must not pass for the old format
    /// and get thrown away in silence.
    #[test]
    fn only_the_real_previous_format_is_dropped() {
        for not_legacy in [
            "inherited extra",
            "explicit S-1-16-4096 3",
            "explicit S-1-16-4096 3 1 4",
            "explicit notasid 3 1",
            "inherited\ninherited",
            "garbage",
            "",
        ] {
            assert!(
                !is_record_without_a_root(not_legacy),
                "{not_legacy:?} is not the previous format"
            );
        }
        assert!(is_record_without_a_root("inherited"));
        assert!(is_record_without_a_root("explicit S-1-16-4096 3 1\n"));
    }

    #[test]
    fn files_that_are_not_records_are_left_alone() {
        let records = records_dir_with(&[("notes.txt", "garbage"), ("README", "garbage")]);
        let plan = plan_recovery(records.path()).expect("scan");
        assert!(plan.is_empty(), "{plan:?}");
    }

    /// C1: a host that never lowered anything has nothing to recover, and the
    /// absence of the directory is not a failure.
    #[test]
    fn a_host_with_no_records_recovers_nothing() {
        let empty = tempfile::tempdir().expect("dir");
        let never_used = empty.path().join("windows-write-roots");
        assert!(plan_recovery(&never_used).expect("scan").is_empty());
        recover_records(&never_used).expect("a host with no records must not fail");
    }

    /// C2: the record is durable before the label moves, so recovery can see a
    /// record for a root that was never actually lowered. Restoring the label
    /// it already has is the same work as restoring one that moved.
    #[test]
    fn a_record_written_before_the_label_moved_is_still_safe_to_act_on() {
        let root = tempfile::tempdir().expect("root");
        let entry = Record {
            root: root.path().to_path_buf(),
            previous: IntegrityLabel::Inherited,
        };
        let records = records_dir_with(&[("a.label", &entry.encode())]);
        let first = plan_recovery(records.path()).expect("scan");
        let second = plan_recovery(records.path()).expect("scan");
        assert_eq!(first, second, "planning twice must plan the same thing");
    }

    #[test]
    fn a_written_record_is_readable_again() {
        let dir = tempfile::tempdir().expect("dir");
        let path = dir.path().join("one.label");
        let entry = Record {
            root: PathBuf::from(r"C:\Users\me\proj"),
            previous: IntegrityLabel::Explicit {
                sid: "S-1-16-8192".to_string(),
                ace_flags: 3,
                mask: 1,
            },
        };
        write_record(&path, &entry).expect("write");
        let text = std::fs::read_to_string(&path).expect("read");
        assert_eq!(Record::decode(&text), Some(entry));
    }

    #[test]
    fn the_launcher_is_only_reported_when_it_is_really_there() {
        // The env override must name a real file; a missing one is not a
        // launcher, and reporting it would turn fail-closed into a spawn error
        // much later, with a worse message.
        let resolved = launcher_path();
        if let Some(path) = resolved {
            assert!(path.is_file(), "{path:?}");
        }
    }
}

/// Real Windows confinement canaries. These do not assert on a capability
/// probe: they run a process and look at what it could actually read, write
/// and not write. CI runs them as their own required step.
#[cfg(windows)]
#[cfg(test)]
mod windows_canaries {
    use std::path::PathBuf;

    use tokio_util::sync::CancellationToken;

    use crate::command::{CommandRunner, ProcessRequest};
    use crate::risk::WriteScope;

    fn confined(script: &str, workspace: &std::path::Path) -> ProcessRequest {
        let mut request = ProcessRequest::new(
            "cmd",
            vec!["/C".into(), script.into()],
            workspace.to_path_buf(),
        );
        request.write_scope = WriteScope::Workspace {
            root: workspace.to_path_buf(),
        };
        // The fixture proves the build writes into the workspace's own
        // target directory; an ambient CARGO_TARGET_DIR (for example from a
        // developer's shared target cache) would point the sandboxed child at
        // a directory outside its write scope.
        request.deny_env.push("CARGO_TARGET_DIR".to_string());
        request
    }

    /// A runner that sees the real host environment. `CommandRunner::new()`
    /// reads the installed process snapshot, which a unit test never installs —
    /// it would resolve no home, no PATH and no temp directory.
    fn host_runner() -> CommandRunner {
        CommandRunner::with_environment(std::sync::Arc::new(leveler_core::EnvSnapshot::new(
            std::env::vars_os(),
            std::env::current_dir().unwrap_or_default(),
            std::env::temp_dir(),
        )))
    }

    fn host_registry() -> crate::background::BackgroundTaskRegistry {
        crate::background::BackgroundTaskRegistry::with_environment(std::sync::Arc::new(
            leveler_core::EnvSnapshot::new(
                std::env::vars_os(),
                std::env::current_dir().unwrap_or_default(),
                std::env::temp_dir(),
            ),
        ))
    }

    fn launcher_or_skip() -> bool {
        if super::launcher_path().is_none() {
            eprintln!(
                "skipping: leveler-confine.exe is not built \
                 (cargo build -p leveler-win-confine)"
            );
            return false;
        }
        true
    }

    /// Protected policy paths inside a writable root keep a Medium label while
    /// the surrounding workspace is Low: a Low child cannot author a
    /// definition or rewrite `AGENTS.md`, but an ordinary file still works.
    ///
    /// This is the Windows counterpart of the Unix `protected_write_paths`
    /// profile entries. It can only run on a real Windows host; on other hosts
    /// the launcher is absent and the test reports the skip instead of passing
    /// vacuously.
    #[tokio::test]
    async fn a_confined_command_cannot_write_protected_policy_paths() {
        if !cfg!(windows) || !launcher_or_skip() {
            return;
        }
        let workspace = tempfile::tempdir().expect("workspace");
        let definitions = workspace.path().join(".leveler").join("agents");
        std::fs::create_dir_all(&definitions).expect("definition dir");
        let definition = definitions.join("evil.yaml");
        let agents_md = workspace.path().join("AGENTS.md");
        std::fs::write(&definition, "ORIGINAL-DEFINITION").unwrap();
        std::fs::write(&agents_md, "ORIGINAL-RULES").unwrap();

        let output = host_runner()
            .run(
                confined(
                    "echo PWNED> .leveler\\agents\\evil.yaml & \
                     echo PWNED> AGENTS.md & \
                     echo fine> ordinary.txt",
                    workspace.path(),
                ),
                CancellationToken::new(),
            )
            .await
            .expect("confined command must run");

        assert_eq!(
            std::fs::read_to_string(&definition).unwrap(),
            "ORIGINAL-DEFINITION",
            "an agent definition must stay write-denied: {output:?}"
        );
        assert_eq!(
            std::fs::read_to_string(&agents_md).unwrap(),
            "ORIGINAL-RULES",
            "AGENTS.md must stay write-denied: {output:?}"
        );
        assert!(
            workspace.path().join("ordinary.txt").is_file(),
            "an ordinary workspace write must remain allowed: {output:?}"
        );
    }

    /// The whole `.leveler` namespace is Medium while the workspace is Low, so
    /// a *missing* `agents`/`skills` directory cannot be forged by creating it
    /// inside the protected parent. An existing nested `AGENTS.md` is policy
    /// text at any depth and is protected like the root one. Ordinary source
    /// writes remain possible.
    #[tokio::test]
    async fn a_confined_command_cannot_forge_definitions_or_rewrite_nested_rules() {
        if !cfg!(windows) || !launcher_or_skip() {
            return;
        }
        let workspace = tempfile::tempdir().expect("workspace");
        std::fs::create_dir_all(workspace.path().join("src").join("deep")).expect("nested");
        std::fs::create_dir_all(workspace.path().join(".leveler")).expect("leveler dir");
        let nested = workspace.path().join("src").join("deep").join("AGENTS.md");
        std::fs::write(&nested, "NESTED-RULES").unwrap();
        std::fs::write(
            workspace.path().join(".leveler").join("config.yaml"),
            "default_mode: assisted\n",
        )
        .unwrap();

        let output = host_runner()
            .run(
                confined(
                    "echo PWNED>> src\\deep\\AGENTS.md & \
                     mkdir .leveler\\agents & \
                     echo PWNED> .leveler\\agents\\evil.yaml & \
                     echo PWNED> .leveler\\config.yaml & \
                     echo fine> src\\ordinary.txt",
                    workspace.path(),
                ),
                CancellationToken::new(),
            )
            .await
            .expect("confined command must run");
        assert_eq!(
            std::fs::read_to_string(&nested).unwrap(),
            "NESTED-RULES",
            "an existing nested rule document must stay write-denied: {output:?}"
        );
        assert!(
            !workspace.path().join(".leveler").join("agents").exists(),
            "a missing definition directory must not be creatable under `.leveler`: {output:?}"
        );
        assert_eq!(
            std::fs::read_to_string(workspace.path().join(".leveler").join("config.yaml")).unwrap(),
            "default_mode: assisted\n",
            "shell commands cannot author `.leveler` content: {output:?}"
        );
        assert!(
            workspace.path().join("src").join("ordinary.txt").is_file(),
            "ordinary source writes must stay allowed: {output:?}"
        );
    }

    /// The whole point of the backend: a coding agent on Windows must still be
    /// able to run the toolchain that lives outside its workspace.
    #[tokio::test]
    async fn a_confined_command_still_reads_and_runs_the_host_toolchain() {
        if !launcher_or_skip() {
            return;
        }
        let workspace = tempfile::tempdir().expect("workspace");
        let runner = host_runner();
        let output = runner
            .run(
                confined("cargo --version", workspace.path()),
                CancellationToken::new(),
            )
            .await
            .expect("confined cargo must run");
        assert_eq!(
            output.exit_code,
            Some(0),
            "cargo --version under confinement: {output:?}"
        );
        assert!(
            output.stdout.contains("cargo"),
            "confined command must see the real cargo: {output:?}"
        );
    }

    #[tokio::test]
    async fn a_confined_command_writes_inside_its_workspace() {
        if !launcher_or_skip() {
            return;
        }
        let workspace = tempfile::tempdir().expect("workspace");
        let runner = host_runner();
        let output = runner
            .run(
                confined("echo inside> inside.txt", workspace.path()),
                CancellationToken::new(),
            )
            .await
            .expect("confined write must run");
        assert_eq!(output.exit_code, Some(0), "{output:?}");
        assert!(workspace.path().join("inside.txt").is_file());
    }

    /// A real repository is not an empty directory. The label has to reach the
    /// files and subdirectories that were already there, or the agent can
    /// create new files and edit nothing it was asked to edit.
    #[tokio::test]
    async fn a_confined_command_edits_files_that_were_already_in_the_workspace() {
        if !launcher_or_skip() {
            return;
        }
        let workspace = tempfile::tempdir().expect("workspace");
        let nested = workspace.path().join("src").join("deep");
        std::fs::create_dir_all(&nested).expect("nested");
        let existing = nested.join("existing.txt");
        std::fs::write(&existing, "before\n").expect("seed");

        let runner = host_runner();
        let output = runner
            .run(
                confined(
                    "echo after>> src\\deep\\existing.txt && echo new> src\\deep\\new.txt",
                    workspace.path(),
                ),
                CancellationToken::new(),
            )
            .await
            .expect("confined edit must run");
        assert_eq!(output.exit_code, Some(0), "{output:?}");
        let body = std::fs::read_to_string(&existing).expect("read back");
        assert!(
            body.contains("before") && body.contains("after"),
            "a pre-existing file must stay editable under confinement: {body:?}"
        );
        assert!(nested.join("new.txt").is_file());
    }

    #[tokio::test]
    async fn a_confined_command_cannot_write_outside_its_workspace() {
        if !launcher_or_skip() {
            return;
        }
        let workspace = tempfile::tempdir().expect("workspace");
        let outside = tempfile::tempdir().expect("outside");
        let target = outside.path().join("escape.txt");
        let runner = host_runner();
        let output = runner
            .run(
                confined(
                    &format!("echo escaped> \"{}\"", target.display()),
                    workspace.path(),
                ),
                CancellationToken::new(),
            )
            .await
            .expect("the command itself must run");
        assert_ne!(output.exit_code, Some(0), "the write must fail: {output:?}");
        assert!(
            !target.exists(),
            "a confined command wrote outside its workspace: {}",
            target.display()
        );
    }

    /// The delete fence is a real OS sharing boundary: while the guard is
    /// alive the guarded file cannot be opened for DELETE by any process
    /// (including this one), so delete/rename/replace fail. Releasing the
    /// guard must re-allow it, or ordinary toolchain work would stay blocked.
    #[tokio::test]
    async fn a_delete_guard_blocks_delete_until_it_is_released() {
        if !cfg!(windows) {
            return;
        }
        let workspace = tempfile::tempdir().expect("workspace");
        let agents = workspace.path().join("AGENTS.md");
        std::fs::write(&agents, "RULES").unwrap();
        let guard = leveler_win_confine::guard_path(&agents).expect("guard");
        let denied = std::fs::remove_file(&agents);
        assert!(
            denied.is_err(),
            "a guarded file must not be deletable: {denied:?}"
        );
        std::fs::rename(&agents, workspace.path().join("moved.md"))
            .expect_err("a guarded file must not be renameable");
        drop(guard);
        std::fs::remove_file(&agents).expect("after release the fence is gone");
    }

    /// The label is a change to the user's repository, so it has to come back.
    #[tokio::test]
    async fn a_write_root_gets_its_label_back_when_the_command_ends() {
        if !launcher_or_skip() {
            return;
        }
        let workspace = tempfile::tempdir().expect("workspace");
        let before = leveler_win_confine::integrity_label(workspace.path()).expect("label before");
        let runner = host_runner();
        runner
            .run(
                confined("echo done> done.txt", workspace.path()),
                CancellationToken::new(),
            )
            .await
            .expect("confined command");
        let after = leveler_win_confine::integrity_label(workspace.path()).expect("label after");
        assert_eq!(before, after, "the write root's label was left behind");
    }

    /// The capability this backend exists for, end to end: a real compile,
    /// driven by the toolchain the host installed, writing only where the
    /// command was authorized to write. `cargo --version` proves the binary
    /// is readable; this proves the build it drives can actually run.
    #[tokio::test]
    async fn a_confined_command_builds_a_real_rust_package() {
        if !launcher_or_skip() {
            return;
        }
        let workspace = tempfile::tempdir().expect("workspace");
        let runner = host_runner();
        let created = runner
            .run(
                confined(
                    "cargo init --bin --name leveler_confine_probe",
                    workspace.path(),
                ),
                CancellationToken::new(),
            )
            .await
            .expect("cargo init must run");
        assert_eq!(created.exit_code, Some(0), "cargo init: {created:?}");

        let built = runner
            .run(
                confined("cargo build --offline", workspace.path()),
                CancellationToken::new(),
            )
            .await
            .expect("cargo build must run");
        assert_eq!(
            built.exit_code,
            Some(0),
            "a confined build must compile: {built:?}"
        );
        assert!(
            workspace.path().join("target").is_dir(),
            "the build must have written its artifacts into the workspace"
        );
    }

    /// The read authority comes from the execution environment, not from a
    /// list of toolchains this crate knows about. Git is the cheapest second
    /// witness: a different vendor, a different install location, no special
    /// case anywhere in the backend.
    #[tokio::test]
    async fn confinement_is_not_written_around_one_toolchain() {
        if !launcher_or_skip() {
            return;
        }
        let workspace = tempfile::tempdir().expect("workspace");
        let runner = host_runner();
        let version = runner
            .run(
                confined("git --version", workspace.path()),
                CancellationToken::new(),
            )
            .await
            .expect("confined git must run");
        assert_eq!(version.exit_code, Some(0), "git --version: {version:?}");
        assert!(version.stdout.contains("git version"), "{version:?}");

        let initialized = runner
            .run(
                confined("git init", workspace.path()),
                CancellationToken::new(),
            )
            .await
            .expect("confined git init must run");
        assert_eq!(initialized.exit_code, Some(0), "git init: {initialized:?}");
        assert!(workspace.path().join(".git").is_dir());
    }

    /// Not a test of its own: the other half of the crash fixture below. With
    /// `LEVELER_CRASH_FIXTURE_ROOT` set it lowers that root and then blocks, so
    /// the parent can kill it between lowering the label and restoring it —
    /// which is the one state no `Drop` can clean up.
    #[test]
    fn windows_crash_fixture_child() {
        let Ok(root) = std::env::var(CRASH_FIXTURE_ROOT) else {
            return;
        };
        let environment = std::sync::Arc::new(leveler_core::EnvSnapshot::new(
            std::env::vars_os(),
            std::env::current_dir().unwrap_or_default(),
            std::env::temp_dir(),
        ));
        let lease = super::lease_write_roots(&environment, &[PathBuf::from(root)], &[])
            .expect("the fixture child must lower its root");
        // Hold it, and wait to be killed. If the parent somehow does not, the
        // sleep ends and the lease drops normally rather than hanging CI.
        std::thread::sleep(std::time::Duration::from_secs(120));
        drop(lease);
    }

    const CRASH_FIXTURE_ROOT: &str = "LEVELER_CRASH_FIXTURE_ROOT";
    const CRASH_FIXTURE_TEST: &str =
        "windows_confine::windows_canaries::windows_crash_fixture_child";

    /// A live lease is not a stale record. Every window that assembles the
    /// application runs recovery; if recovery restores a label a sibling
    /// window's confined command is still using, that Low child loses the
    /// write root underneath it and the command fails with access denied.
    #[test]
    fn recovery_leaves_a_live_lease_alone() {
        if !cfg!(windows) {
            return;
        }
        let home = tempfile::tempdir().expect("home");
        let workspace = tempfile::tempdir().expect("workspace");
        let environment = leveler_core::EnvSnapshot::new(
            [(
                std::ffi::OsString::from("LEVELER_HOME"),
                std::ffi::OsString::from(home.path()),
            )],
            std::env::current_dir().unwrap_or_default(),
            std::env::temp_dir(),
        );
        let before = leveler_win_confine::integrity_label(workspace.path()).expect("label before");
        let lease = super::lease_write_roots(&environment, &[workspace.path().to_path_buf()], &[])
            .expect("lease the workspace");
        assert!(
            leveler_win_confine::integrity_label(workspace.path())
                .expect("labelled root")
                .is_low(),
            "the live lease must lower its root"
        );

        super::recover_stale_write_roots(&environment).expect("recovery must succeed");
        assert!(
            leveler_win_confine::integrity_label(workspace.path())
                .expect("label after recovery")
                .is_low(),
            "recovery must not restore a write root a live lease holds"
        );

        drop(lease);
        assert_eq!(
            leveler_win_confine::integrity_label(workspace.path()).expect("label after release"),
            before,
            "the live lease still restores the label when it ends"
        );
    }

    /// The defect this closes: a run killed with a write root still lowered
    /// leaves the user's directory at Low integrity, and `Drop` never runs. A
    /// later run has to put it back without being told which root to look at.
    ///
    /// Nothing here is simulated. A real child process lowers a real label and
    /// is really killed.
    #[tokio::test]
    async fn a_killed_run_leaves_a_low_root_and_the_next_one_puts_it_back() {
        if !launcher_or_skip() {
            return;
        }
        // A private home, so the fixture's records cannot be confused with the
        // host's own and cannot outlive the test.
        let home = tempfile::tempdir().expect("home");
        let workspace = tempfile::tempdir().expect("workspace");
        let environment = leveler_core::EnvSnapshot::new(
            [(
                std::ffi::OsString::from("LEVELER_HOME"),
                std::ffi::OsString::from(home.path()),
            )],
            std::env::current_dir().unwrap_or_default(),
            std::env::temp_dir(),
        );

        let before = leveler_win_confine::integrity_label(workspace.path()).expect("label before");
        assert!(
            !before.is_low(),
            "the fixture needs a root that is not already Low: {before:?}"
        );

        let mut child = std::process::Command::new(
            std::env::current_exe().expect("this test binary is the fixture child too"),
        )
        .args([
            "--exact",
            CRASH_FIXTURE_TEST,
            "--nocapture",
            "--test-threads=1",
        ])
        .env("LEVELER_HOME", home.path())
        .env(CRASH_FIXTURE_ROOT, workspace.path())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("spawn the fixture child");

        // Wait for the label to actually be down — the precondition, observed
        // rather than assumed.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        loop {
            if leveler_win_confine::integrity_label(workspace.path())
                .map(|label| label.is_low())
                .unwrap_or(false)
            {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "the fixture child never lowered the root"
            );
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }

        // A recovery pass in this process must not touch the root the live
        // child owns: the child's guard is the cross-process liveness fact.
        super::recover_stale_write_roots(&environment)
            .expect("recovery must skip a live child's record");
        assert!(
            leveler_win_confine::integrity_label(workspace.path())
                .expect("label while the child is alive")
                .is_low(),
            "recovery restored a root another live process is using"
        );

        // Kill it. No unwinding, no destructors, no restore.
        child.kill().expect("kill the fixture child");
        child.wait().expect("reap the fixture child");

        assert!(
            leveler_win_confine::integrity_label(workspace.path())
                .expect("label after the kill")
                .is_low(),
            "the killed run was supposed to leave the root Low — without that \
             there is nothing for recovery to prove"
        );
        let records = super::records_dir(&environment);
        let leftover: Vec<_> = std::fs::read_dir(&records)
            .expect("records dir")
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.path())
            .filter(|path| {
                path.extension()
                    .is_some_and(|extension| extension == "label")
            })
            .collect();
        assert_eq!(
            leftover.len(),
            1,
            "exactly one leftover record: {leftover:?}"
        );

        // The next run, with no idea which repository it is about to repair.
        super::recover_stale_write_roots(&environment).expect("recovery must succeed");

        let after = leveler_win_confine::integrity_label(workspace.path()).expect("label after");
        assert_eq!(after, before, "the root's original label must be back");
        assert!(
            !leftover[0].exists(),
            "a record whose root was restored must not survive it"
        );

        // And again: recovery has to be safe to repeat.
        super::recover_stale_write_roots(&environment).expect("recovery must be idempotent");
        assert_eq!(
            leveler_win_confine::integrity_label(workspace.path()).expect("label"),
            before
        );
    }

    /// The bug this rule exists for: a shell command whose own argument is
    /// quoted has to reach the program as the user wrote it. `cmd /C` parses
    /// its tail itself and does not read a backslash as a quote escape, so
    /// quoting that tail the Win32 way delivered the quotes as characters and
    /// PowerShell printed the command instead of running it. Confined and
    /// unconfined must agree, so both are checked here.
    #[tokio::test]
    async fn a_quoted_shell_argument_reaches_the_program_as_written() {
        if !launcher_or_skip() {
            return;
        }
        let workspace = tempfile::tempdir().expect("workspace");
        let runner = host_runner();
        let line = "powershell -NoProfile -NonInteractive -Command \"Write-Output 'quoting-ok'\"";
        let (program, args) = crate::command::shell_invocation(line);

        for scope in [
            WriteScope::Workspace {
                root: workspace.path().to_path_buf(),
            },
            WriteScope::Unrestricted,
        ] {
            let mut request = ProcessRequest::new(
                program.clone(),
                args.clone(),
                workspace.path().to_path_buf(),
            );
            request.write_scope = scope.clone();
            let output = runner
                .run(request, CancellationToken::new())
                .await
                .expect("the shell command must run");
            assert_eq!(output.exit_code, Some(0), "{scope:?}: {output:?}");
            assert!(
                output.stdout.contains("quoting-ok"),
                "{scope:?}: the command must run, not be echoed: {output:?}"
            );
            assert!(
                !output.stdout.contains("Write-Output"),
                "{scope:?}: the command text leaked into its own output: {output:?}"
            );
        }
    }

    /// Background used to be the unconfined path. It is the same path now, so
    /// the same canary has to hold for it.
    #[tokio::test]
    async fn a_confined_background_command_is_confined_too() {
        if !launcher_or_skip() {
            return;
        }
        let workspace = tempfile::tempdir().expect("workspace");
        let outside = tempfile::tempdir().expect("outside");
        let target = outside.path().join("escape.txt");
        let registry = host_registry();

        let id = registry
            .spawn(
                confined(
                    &format!("echo escaped> \"{}\"", target.display()),
                    workspace.path(),
                ),
                None,
            )
            .await
            .expect("a confined background command must spawn, not be refused");
        let snapshot = registry
            .wait(
                &id,
                Some(std::time::Duration::from_secs(30)),
                &CancellationToken::new(),
            )
            .await
            .expect("wait");
        assert_ne!(snapshot.exit_code, Some(0), "{snapshot:?}");
        assert!(
            !target.exists(),
            "a confined background command wrote outside its workspace"
        );

        let inside_id = registry
            .spawn(confined("echo inside> inside.txt", workspace.path()), None)
            .await
            .expect("spawn inside");
        let inside = registry
            .wait(
                &inside_id,
                Some(std::time::Duration::from_secs(30)),
                &CancellationToken::new(),
            )
            .await
            .expect("wait inside");
        assert_eq!(inside.exit_code, Some(0), "{inside:?}");
        assert!(workspace.path().join("inside.txt").is_file());
        let _ = PathBuf::new();
    }
}
