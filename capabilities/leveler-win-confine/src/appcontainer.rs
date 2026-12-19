//! Windows AppContainer support for a read-only role's command.
//!
//! Mandatory Integrity Control (the Low-integrity launcher) confines writes but
//! leaves reads and the network open. A read-only seat needs the other half:
//! an AppContainer, whose token carries a package SID with no network
//! capability by default and whose file access is exactly the DACL granted to
//! that SID.
//!
//! The flow is the documented desktop-app one:
//! 1. `CreateAppContainerProfile` creates a per-command profile and returns its
//!    SID (with `internetClient` only when the frozen network scope allows the
//!    network).
//! 2. The launcher grants the SID read/execute (or modify, for the private
//!    scratch/cache) on the host-authorized roots with `icacls`.
//! 3. `CreateProcessW` with `EXTENDED_STARTUPINFO_PRESENT` and
//!    `PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES` launches the command under
//!    that package SID. This is the documented launch path; it does not need a
//!    separately minted token.
//! 4. After the child exits, the grants are removed and the profile deleted.
//!
//! Older builds exposed an undocumented `CreateAppContainerToken` in
//! `userenv.dll`; current Windows 11 builds moved the export to
//! `KernelBase.dll`, and calling that export with the old three-argument
//! contract faults (`STATUS_ACCESS_VIOLATION`) rather than returning an error.
//! The launcher therefore uses the documented process-attribute path, which is
//! stable across builds and needs no run-time symbol resolution. A host that
//! cannot initialize the attribute list reports no AppContainer backend and
//! the execution layer fails closed instead of running an unconfined command.

use std::ffi::OsStr;
use std::fs::{File, OpenOptions};
use std::io::{self, Write as _};
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use windows_sys::Win32::Foundation::LocalFree;
use windows_sys::Win32::Security::Authorization::{ConvertSidToStringSidW, ConvertStringSidToSidW};
use windows_sys::Win32::Security::Isolation::{
    CreateAppContainerProfile, DeleteAppContainerProfile,
};
use windows_sys::Win32::Security::{PSID, SID_AND_ATTRIBUTES};
use windows_sys::Win32::System::Threading::{
    DeleteProcThreadAttributeList, InitializeProcThreadAttributeList,
};

/// `SE_GROUP_ENABLED`.
const SE_GROUP_ENABLED: u32 = 0x0000_0004;
/// The AppContainer capability that permits outbound internet access.
const INTERNET_CLIENT_SID: &str = "S-1-15-3-1";

fn wide(value: &OsStr) -> Vec<u16> {
    value.encode_wide().chain(std::iter::once(0)).collect()
}

fn hresult(error: i32) -> io::Error {
    io::Error::from_raw_os_error(error)
}

/// One per-command AppContainer profile. Deleting it on Drop removes the
/// package identity; the SID and capability allocations are released with
/// `LocalFree`.
pub struct AppContainerProfile {
    name: String,
    sid: PSID,
    capabilities: Vec<PSID>,
}

// The profile is used from one launcher thread only; the raw SID does not
// travel across threads.
impl std::fmt::Debug for AppContainerProfile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AppContainerProfile")
            .field("name", &self.name)
            .field("sid", &self.sid_string())
            .finish()
    }
}

impl AppContainerProfile {
    /// Create a unique profile. `allow_network` decides whether the package
    /// gets the `internetClient` capability: without it the AppContainer has no
    /// outbound network at all, which is exactly `NetworkScope::None`.
    pub fn create(allow_network: bool) -> io::Result<Self> {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos())
            .unwrap_or_default();
        let name = format!("Leveler.Review.{}.{}", std::process::id(), stamp);
        let wide_name = wide(OsStr::new(&name));
        let mut capability_sids: Vec<PSID> = Vec::new();
        if allow_network {
            let sid_w = wide(OsStr::new(INTERNET_CLIENT_SID));
            let mut sid: PSID = std::ptr::null_mut();
            // SAFETY: `sid_w` is NUL-terminated and `sid` receives an
            // allocated SID owned by this profile.
            if unsafe { ConvertStringSidToSidW(sid_w.as_ptr(), &mut sid) } == 0 {
                return Err(io::Error::last_os_error());
            }
            capability_sids.push(sid);
        }
        let capability_entries: Vec<SID_AND_ATTRIBUTES> = capability_sids
            .iter()
            .map(|sid| SID_AND_ATTRIBUTES {
                Sid: *sid,
                Attributes: SE_GROUP_ENABLED,
            })
            .collect();
        let mut sid: PSID = std::ptr::null_mut();
        let capability_ptr = if capability_entries.is_empty() {
            std::ptr::null()
        } else {
            capability_entries.as_ptr()
        };
        // SAFETY: the name is NUL-terminated; `capability_entries` is a live
        // array of `count` entries (or null with count 0); `sid` is an
        // out-param.
        let result = unsafe {
            CreateAppContainerProfile(
                wide_name.as_ptr(),
                wide_name.as_ptr(),
                wide_name.as_ptr(),
                capability_ptr,
                capability_entries.len() as u32,
                &mut sid,
            )
        };
        if result < 0 {
            for sid in &capability_sids {
                // SAFETY: each SID was allocated by ConvertStringSidToSidW.
                unsafe { LocalFree(*sid) };
            }
            return Err(hresult(result));
        }
        Ok(Self {
            name,
            sid,
            capabilities: capability_sids,
        })
    }

    /// The package SID in the native form required by the process-attribute
    /// launch path. It stays valid for this profile's lifetime.
    pub fn sid(&self) -> PSID {
        self.sid
    }

    /// The capability SIDs attached to the profile (empty without network).
    pub fn capabilities(&self) -> &[PSID] {
        &self.capabilities
    }

    /// The SID in SDDL/`icacls` spelling (`S-1-15-2-...`).
    pub fn sid_string(&self) -> String {
        let mut text: *mut u16 = std::ptr::null_mut();
        // SAFETY: `self.sid` is a live SID; `text` receives a LocalAlloc'd
        // string released immediately below.
        if unsafe { ConvertSidToStringSidW(self.sid, &mut text) } == 0 {
            return String::new();
        }
        // SAFETY: `text` is a NUL-terminated UTF-16 string allocated by
        // `ConvertSidToStringSidW`; count its units, copy them, then release it.
        let length = unsafe {
            let mut length = 0usize;
            while *text.add(length) != 0 {
                length += 1;
            }
            length
        };
        // SAFETY: the string is NUL-terminated and `length` counts its units.
        let value = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(text, length) });
        // SAFETY: `text` came from ConvertSidToStringSidW, which allocates with
        // LocalAlloc; LocalFree is its matching release.
        unsafe { LocalFree(text.cast()) };
        value
    }

    /// The profile's generated name, used to delete a profile left behind by a
    /// crashed launcher.
    pub fn name(&self) -> &str {
        &self.name
    }
}

impl Drop for AppContainerProfile {
    fn drop(&mut self) {
        let name = wide(OsStr::new(&self.name));
        // SAFETY: the name is NUL-terminated; deleting a profile is safe and
        // idempotent for cleanup. Every SID was allocated by the matching
        // profile/capability API and is freed exactly once here.
        unsafe {
            DeleteAppContainerProfile(name.as_ptr());
            LocalFree(self.sid);
            for sid in &self.capabilities {
                LocalFree(*sid);
            }
        }
    }
}

/// Give the package SID read/execute (or modify) access to one root. The ACE
/// is inheritable on directories, so Windows propagates it through the
/// existing tree; no per-file walk is needed and a protected child stays
/// denied (fail-closed) instead of being rewritten. Paths are passed to the
/// security API verbatim, so long and Unicode paths are preserved.
pub fn grant_root(path: &Path, sid: &str, write: bool) -> io::Result<()> {
    crate::windows::grant_sid_access(path, sid, write)
}

/// Remove every allow/deny ACE for this package SID from `path`. The removal
/// propagates into inherited copies, so a single directory write cleans the
/// whole subtree it granted.
pub fn revoke_root(path: &Path, sid: &str) -> io::Result<()> {
    crate::windows::revoke_sid_access(path, sid)
}

/// Delete a profile by name (recovery of one a crashed launcher left behind).
fn delete_profile_by_name(name: &str) {
    let wide_name = wide(OsStr::new(name));
    // SAFETY: the name is NUL-terminated; deleting a missing profile is a
    // harmless failure ignored by the caller.
    unsafe {
        DeleteAppContainerProfile(wide_name.as_ptr());
    }
}

const JOURNAL_MAGIC: &str = "leveler-appcontainer-grant 1";
/// Override for tests and isolated installations.
const JOURNAL_DIR_ENV: &str = "LEVELER_APPCONTAINER_GRANT_DIR";

fn journal_dir() -> io::Result<PathBuf> {
    if let Some(dir) = std::env::var_os(JOURNAL_DIR_ENV).filter(|value| !value.is_empty()) {
        return Ok(PathBuf::from(dir));
    }
    std::env::var_os("LOCALAPPDATA")
        .filter(|value| !value.is_empty())
        .map(|local| {
            PathBuf::from(local)
                .join("CodeLeveler")
                .join("appcontainer-grants")
        })
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                "no LOCALAPPDATA is available for the AppContainer grant journal",
            )
        })
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct GrantRecord {
    profile: String,
    sid: String,
    /// Each granted root and whether it was granted modify (write) access.
    roots: Vec<(PathBuf, bool)>,
}

fn encode_record(record: &GrantRecord) -> String {
    let mut out = String::from(JOURNAL_MAGIC);
    out.push('\n');
    out.push_str("profile ");
    out.push_str(&record.profile);
    out.push('\n');
    out.push_str("sid ");
    out.push_str(&record.sid);
    out.push('\n');
    for (root, modify) in &record.roots {
        out.push_str("root ");
        out.push(if *modify { 'w' } else { 'r' });
        out.push(' ');
        out.push_str(&root.display().to_string());
        out.push('\n');
    }
    out
}

fn decode_record(text: &str) -> Option<GrantRecord> {
    let mut lines = text.lines();
    if lines.next()?.trim_end() != JOURNAL_MAGIC {
        return None;
    }
    let profile = lines.next()?.strip_prefix("profile ")?.trim_end();
    if profile.is_empty() {
        return None;
    }
    let sid = lines.next()?.strip_prefix("sid ")?.trim_end();
    if !sid.starts_with("S-1-") {
        return None;
    }
    let mut roots = Vec::new();
    for line in lines {
        let line = line.trim_end();
        if line.is_empty() {
            continue;
        }
        let rest = line.strip_prefix("root ")?;
        let (mode, path) = rest.split_once(' ')?;
        let modify = match mode {
            "r" => false,
            "w" => true,
            _ => return None,
        };
        if path.is_empty() {
            return None;
        }
        roots.push((PathBuf::from(path), modify));
    }
    if roots.is_empty() {
        return None;
    }
    Some(GrantRecord {
        profile: profile.to_string(),
        sid: sid.to_string(),
        roots,
    })
}

/// The durable record of one launcher's AppContainer ACL grants.
///
/// Written (atomically, before the first ACE is added) so a launcher that is
/// killed mid-command leaves enough evidence for the next launcher or runtime
/// startup to revoke its SID. The live launcher holds an exclusive lock on the
/// companion `.lock` file for its whole lifetime; recovery skips locked
/// records so it can never revoke a concurrently running command's grants.
struct GrantJournal {
    grant_path: PathBuf,
    lock_path: PathBuf,
    lock: Option<File>,
    finished: bool,
}

impl GrantJournal {
    fn begin(dir: &Path, record: &GrantRecord) -> io::Result<Self> {
        std::fs::create_dir_all(dir)?;
        let stem = record.profile.replace(['/', '\\', ':'], "_");
        let grant_path = dir.join(format!("{stem}.grant"));
        let lock_path = dir.join(format!("{stem}.lock"));
        let lock = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(&lock_path)?;
        if !crate::windows::try_lock_file_exclusive(&lock)? {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                format!(
                    "AppContainer grant journal {} is locked by a live launcher",
                    lock_path.display()
                ),
            ));
        }
        let temp = dir.join(format!("{stem}.grant.tmp"));
        let _ = std::fs::remove_file(&temp);
        let write = (|| -> io::Result<()> {
            let mut file = OpenOptions::new()
                .create_new(true)
                .write(true)
                .open(&temp)?;
            file.write_all(encode_record(record).as_bytes())?;
            file.sync_all()?;
            std::fs::rename(&temp, &grant_path)
        })();
        if let Err(error) = write {
            let _ = std::fs::remove_file(&temp);
            let _ = std::fs::remove_file(&lock_path);
            return Err(error);
        }
        Ok(Self {
            grant_path,
            lock_path,
            lock: Some(lock),
            finished: false,
        })
    }

    /// The grants are revoked: remove the durable record, then release and
    /// remove the liveness lock.
    fn finish(mut self) {
        let _ = std::fs::remove_file(&self.grant_path);
        self.finished = true;
        drop(self.lock.take());
        let _ = std::fs::remove_file(&self.lock_path);
    }

    /// Rollback completed (no grants remain): discard the record quietly.
    fn discard(self) {
        let _ = std::fs::remove_file(&self.grant_path);
        let mut this = self;
        this.finished = true;
        drop(this.lock.take());
        let _ = std::fs::remove_file(&this.lock_path);
    }
}

impl Drop for GrantJournal {
    fn drop(&mut self) {
        // A journal that was not finished stays on disk on purpose: it is the
        // evidence a later recovery pass uses to revoke whatever does remain.
        let _ = self.finished;
    }
}

fn unreadable_journals(paths: &[PathBuf]) -> io::Error {
    let names: Vec<String> = paths
        .iter()
        .map(|path| path.display().to_string())
        .collect();
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!(
            "cannot read {} AppContainer grant journal(s), so the ACL grants they describe cannot \
             be revoked and confined read execution is refused. Inspect and remove them once the \
             recorded roots are known to be clean: {}",
            names.len(),
            names.join(", ")
        ),
    )
}

/// One launcher's live grant record. Created before the first ACE is added;
/// `finish` removes the record after every grant is revoked, while dropping it
/// without finishing (or a process kill) leaves the record for recovery.
pub struct GrantSession {
    journal: GrantJournal,
}

impl GrantSession {
    pub fn begin(profile: &str, sid: &str, roots: &[(PathBuf, bool)]) -> io::Result<Self> {
        let dir = journal_dir()?;
        let record = GrantRecord {
            profile: profile.to_string(),
            sid: sid.to_string(),
            roots: roots.to_vec(),
        };
        Ok(Self {
            journal: GrantJournal::begin(&dir, &record)?,
        })
    }

    /// Every granted root has been revoked: delete the durable record.
    pub fn finish(self) {
        self.journal.finish();
    }

    /// No grant remains (a grant failed and was rolled back): discard quietly.
    pub fn discard(self) {
        self.journal.discard();
    }
}

/// Revoke the grants recorded in every stale journal under `dir`, then delete
/// the record and the profile it names. A journal whose lock is held belongs
/// to a live launcher and is skipped. Idempotent; a missing directory is not
/// an error. A corrupt journal fails closed with its path in the message.
fn recover_stale_grants_in(dir: &Path) -> io::Result<()> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    let mut grants: Vec<PathBuf> = Vec::new();
    for entry in entries {
        let entry = entry?;
        let path = entry.path();
        if path.extension().is_some_and(|ext| ext == "grant") {
            grants.push(path);
        }
    }
    grants.sort();
    let mut failures: Vec<String> = Vec::new();
    let mut unreadable: Vec<PathBuf> = Vec::new();
    for grant_path in grants {
        let lock_path = grant_path.with_extension("lock");
        let lock = match OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(&lock_path)
        {
            Ok(file) => file,
            Err(error) => {
                failures.push(format!("{}: {error}", grant_path.display()));
                continue;
            }
        };
        match crate::windows::try_lock_file_exclusive(&lock) {
            Ok(true) => {}
            Ok(false) => continue,
            Err(error) => {
                failures.push(format!("{}: {error}", grant_path.display()));
                continue;
            }
        }
        let text = match std::fs::read_to_string(&grant_path) {
            Ok(text) => text,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                drop(lock);
                let _ = std::fs::remove_file(&lock_path);
                continue;
            }
            Err(_) => {
                unreadable.push(grant_path.clone());
                continue;
            }
        };
        let Some(record) = decode_record(&text) else {
            unreadable.push(grant_path.clone());
            continue;
        };
        let mut revoked_all = true;
        for (root, _modify) in &record.roots {
            if let Err(error) = revoke_root(root, &record.sid) {
                failures.push(format!("{}: {error}", root.display()));
                revoked_all = false;
            }
        }
        if revoked_all {
            delete_profile_by_name(&record.profile);
            let _ = std::fs::remove_file(&grant_path);
            drop(lock);
            let _ = std::fs::remove_file(&lock_path);
        }
    }
    if !unreadable.is_empty() {
        return Err(unreadable_journals(&unreadable));
    }
    if !failures.is_empty() {
        return Err(io::Error::other(format!(
            "could not revoke {} stale AppContainer grant root(s); their journals are kept for \
             the next attempt: {}",
            failures.len(),
            failures.join(", ")
        )));
    }
    Ok(())
}

/// Revoke every stale AppContainer grant this installation left behind (a
/// launcher killed mid-command). Called from the launcher before it grants a
/// new SID and from runtime startup, so a leaked ACE never outlives the next
/// confined read or application start.
pub fn recover_stale_grants() -> io::Result<()> {
    let dir = journal_dir()?;
    recover_stale_grants_in(&dir)
}

/// Whether the documented AppContainer launch attribute list can be created.
/// The probe allocates and initializes the same list the launcher uses; it
/// does not launch a child.
pub fn launch_attributes_supported() -> bool {
    let mut size = 0usize;
    // SAFETY: the first call only asks for the required buffer size.
    unsafe { InitializeProcThreadAttributeList(std::ptr::null_mut(), 1, 0, &mut size) };
    if size == 0 {
        return false;
    }
    let words = size.div_ceil(std::mem::size_of::<u128>());
    let mut storage = vec![0u128; words];
    let list = storage.as_mut_ptr().cast::<std::ffi::c_void>();
    // SAFETY: `list` points at `size` bytes of aligned storage.
    if unsafe { InitializeProcThreadAttributeList(list, 1, 0, &mut size) } == 0 {
        return false;
    }
    // SAFETY: the list was initialized above.
    unsafe { DeleteProcThreadAttributeList(list) };
    true
}

/// Whether this host can create an AppContainer profile and initialize the
/// documented process-attribute launch list. Probed once; both halves are
/// exercised before a host is reported as supported.
pub fn appcontainer_supported() -> bool {
    static SUPPORTED: OnceLock<bool> = OnceLock::new();
    *SUPPORTED
        .get_or_init(|| AppContainerProfile::create(false).is_ok() && launch_attributes_supported())
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_profile_name_stays_within_the_appcontainer_limit() {
        let name = format!("Leveler.Review.{}.{}", std::process::id(), u128::MAX);
        assert!(name.len() <= 64, "{name}");
    }

    #[test]
    fn the_documented_launch_attribute_path_is_available_on_this_host() {
        assert!(super::launch_attributes_supported());
    }

    #[test]
    fn a_profile_exposes_its_package_sid() {
        let profile = super::AppContainerProfile::create(false).expect("create a profile");
        assert!(!profile.sid().is_null());
        assert!(profile.capabilities().is_empty());
    }
}

#[cfg(test)]
mod grant_tests {
    use super::*;

    const TEST_SID: &str = "S-1-15-2-1111111-2222222-3333333-4444444-5555555-6666666-7777777";

    fn has(path: &Path) -> bool {
        crate::windows::acl_contains_sid(path, TEST_SID).unwrap()
    }

    #[test]
    fn a_grant_reaches_existing_children_and_a_revoke_removes_it() {
        let root = tempfile::tempdir().unwrap();
        let sub = root.path().join("sub");
        std::fs::create_dir_all(&sub).unwrap();
        let file = sub.join("a.txt");
        std::fs::write(&file, "hi").unwrap();

        grant_root(root.path(), TEST_SID, false).expect("grant");
        assert!(has(root.path()), "root must carry the explicit ACE");
        assert!(has(&sub), "an existing subdirectory must inherit the ACE");
        assert!(has(&file), "an existing file must inherit the ACE");

        revoke_root(root.path(), TEST_SID).expect("revoke");
        assert!(!has(root.path()), "root ACE must be gone");
        assert!(!has(&sub), "inherited directory ACE must be gone");
        assert!(!has(&file), "inherited file ACE must be gone");
        revoke_root(root.path(), TEST_SID).expect("revoke is idempotent");
    }

    #[test]
    fn a_grant_on_a_single_file_does_not_fail_on_inheritance_flags() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("one.txt");
        std::fs::write(&file, "x").unwrap();
        grant_root(&file, TEST_SID, true).expect("grant file");
        assert!(has(&file));
        revoke_root(&file, TEST_SID).expect("revoke file");
        assert!(!has(&file));
    }

    #[test]
    fn a_journal_round_trips_and_rejects_corruption() {
        let record = GrantRecord {
            profile: "Leveler.Review.1.2".to_string(),
            sid: TEST_SID.to_string(),
            roots: vec![
                (PathBuf::from(r"C:\work\repo"), false),
                (PathBuf::from(r"C:\work\out"), true),
            ],
        };
        let encoded = encode_record(&record);
        assert_eq!(decode_record(&encoded), Some(record));
        for bad in [
            "",
            "leveler-appcontainer-grant 99\nprofile p\nsid S-1-15-2-1\nroot r C:\\x\n",
            "leveler-appcontainer-grant 1\nprofile p\nsid S-1-15-2-1\n",
            "leveler-appcontainer-grant 1\nprofile p\nsid nope\nroot r C:\\x\n",
            "leveler-appcontainer-grant 1\nprofile p\nsid S-1-15-2-1\nroot x C:\\x\n",
            "leveler-appcontainer-grant 1\nprofile p\nsid S-1-15-2-1\nroot r \n",
        ] {
            assert_eq!(decode_record(bad), None, "{bad:?}");
        }
    }

    fn write_stale_journal(dir: &Path, profile: &str, roots: &[(PathBuf, bool)]) -> PathBuf {
        let record = GrantRecord {
            profile: profile.to_string(),
            sid: TEST_SID.to_string(),
            roots: roots.to_vec(),
        };
        let path = dir.join(format!("{profile}.grant"));
        std::fs::write(&path, encode_record(&record)).unwrap();
        path
    }

    #[test]
    fn recovery_revokes_a_stale_grant_and_skips_a_live_one() {
        let dir = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        let sub = root.path().join("child");
        std::fs::create_dir_all(&sub).unwrap();
        let file = sub.join("f.txt");
        std::fs::write(&file, "x").unwrap();
        grant_root(root.path(), TEST_SID, false).expect("grant");

        // A live launcher holds the lock file: recovery must leave both its
        // grant and its journal alone.
        let grant_path = write_stale_journal(
            dir.path(),
            "Leveler.Review.live",
            &[(root.path().to_path_buf(), false)],
        );
        let lock_path = grant_path.with_extension("lock");
        let live_lock = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(&lock_path)
            .unwrap();
        assert!(crate::windows::try_lock_file_exclusive(&live_lock).unwrap());
        recover_stale_grants_in(dir.path()).expect("recovery with a live journal");
        assert!(has(&file), "a live launcher's grant must not be revoked");
        assert!(grant_path.exists(), "a live journal must be kept");
        drop(live_lock);

        // The launcher died: the lock is free, so recovery revokes the grant
        // and removes the record.
        recover_stale_grants_in(dir.path()).expect("recovery of a stale grant");
        assert!(!has(root.path()));
        assert!(!has(&sub));
        assert!(!has(&file), "inherited ACEs must be revoked too");
        assert!(!grant_path.exists());
        recover_stale_grants_in(dir.path()).expect("recovery is idempotent");
    }

    #[test]
    fn a_corrupt_journal_fails_closed_and_names_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("broken.grant");
        std::fs::write(&path, "garbage").unwrap();
        let error = recover_stale_grants_in(dir.path()).expect_err("must refuse");
        assert!(error.to_string().contains("broken.grant"), "{error}");
        assert!(path.exists(), "the corrupt record stays for inspection");
    }

    #[test]
    fn a_finished_journal_removes_its_record_and_lock() {
        let dir = tempfile::tempdir().unwrap();
        let record = GrantRecord {
            profile: "Leveler.Review.journal".to_string(),
            sid: TEST_SID.to_string(),
            roots: vec![(PathBuf::from(r"C:\work\repo"), false)],
        };
        let journal = GrantJournal::begin(dir.path(), &record).expect("journal");
        let grant_path = journal.grant_path.clone();
        let lock_path = journal.lock_path.clone();
        assert!(grant_path.is_file());
        assert!(lock_path.is_file());
        journal.finish();
        assert!(!grant_path.exists());
        assert!(!lock_path.exists());
    }
}
