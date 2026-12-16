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
use std::io;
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

/// Give the package SID access to one root. `write` selects modify (the
/// command's private scratch/cache) instead of read/execute (the reviewed
/// object). Recursive because a Windows DACL grant does not rewrite existing
/// children; `/C` continues past individual failures and `/Q` keeps output
/// quiet.
pub fn grant_root(path: &Path, sid: &str, write: bool) -> io::Result<()> {
    let access = if write { "M" } else { "RX" };
    icacls(
        path,
        &[
            "/grant",
            &format!("*{sid}:(OI)(CI){access}"),
            "/T",
            "/C",
            "/Q",
        ],
    )
}

/// Remove exactly this package SID's ACEs. Other commands' grants and the
/// user's own ACLs are untouched.
pub fn revoke_root(path: &Path, sid: &str) -> io::Result<()> {
    icacls(path, &["/remove:g", &format!("*{sid}"), "/T", "/C", "/Q"])
}

fn icacls(path: &Path, args: &[&str]) -> io::Result<()> {
    let system_root = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
    let program = PathBuf::from(system_root).join("System32/icacls.exe");
    let output = std::process::Command::new(&program)
        .arg(path)
        .args(args)
        .output()
        .map_err(|error| {
            io::Error::new(
                error.kind(),
                format!("cannot run {}: {error}", program.display()),
            )
        })?;
    if output.status.success() {
        return Ok(());
    }
    Err(io::Error::other(format!(
        "icacls {} {:?} failed with {}: {}",
        path.display(),
        args,
        output.status,
        String::from_utf8_lossy(&output.stderr).trim()
    )))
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
