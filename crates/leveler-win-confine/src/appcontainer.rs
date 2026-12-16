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
//! 3. `CreateAppContainerToken` turns that SID into a primary token, and
//!    `CreateProcessAsUserW` launches the command under it.
//! 4. After the child exits, the grants are removed and the profile deleted.
//!
//! `CreateAppContainerProfile`/`DeleteAppContainerProfile` are public; the
//! token constructor lives in `userenv.dll` and is not declared by the SDK
//! headers. It is resolved from the loaded DLL at run time instead of through
//! a link-time import: the MinGW import library omits the symbol, and a
//! missing export must disable the backend (fail closed), not break the
//! launcher's build. The capability probe resolves it once as well.

use std::ffi::OsStr;
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use windows_sys::Win32::Foundation::{HANDLE, LocalFree};
use windows_sys::Win32::Security::Authorization::{ConvertSidToStringSidW, ConvertStringSidToSidW};
use windows_sys::Win32::Security::Isolation::{
    CreateAppContainerProfile, DeleteAppContainerProfile,
};
use windows_sys::Win32::Security::{PSID, SID_AND_ATTRIBUTES};
use windows_sys::Win32::System::LibraryLoader::{
    GetModuleHandleW, GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
};

/// `SE_GROUP_ENABLED`.
const SE_GROUP_ENABLED: u32 = 0x0000_0004;
/// The AppContainer capability that permits outbound internet access.
const INTERNET_CLIENT_SID: &str = "S-1-15-3-1";

/// `CreateAppContainerToken`: a package SID becomes a primary token. A null
/// source token means "this process's token".
type CreateAppContainerTokenFn =
    unsafe extern "system" fn(token: HANDLE, sid: PSID, out: *mut HANDLE) -> i32;

/// Resolve the undocumented export from `userenv.dll`.
///
/// The lookup, not the declaration, is the capability gate: hosts (or import
/// libraries) without the export report no AppContainer backend, and the
/// execution layer refuses a read-confined command instead of falling back to
/// Low integrity with open reads.
fn create_app_container_token_fn() -> io::Result<CreateAppContainerTokenFn> {
    static RESOLVED: OnceLock<Option<CreateAppContainerTokenFn>> = OnceLock::new();
    let resolved = *RESOLVED.get_or_init(|| {
        let name = wide(OsStr::new("userenv.dll"));
        // SAFETY: `name` is NUL-terminated. The public APIs above already load
        // userenv.dll; if it is not loaded yet, load it only from System32 so a
        // same-named DLL next to the launcher cannot be substituted. The handle
        // is process-lifetime and intentionally not freed.
        let module = unsafe { GetModuleHandleW(name.as_ptr()) };
        let module = if module.is_null() {
            unsafe {
                LoadLibraryExW(
                    name.as_ptr(),
                    std::ptr::null_mut(),
                    LOAD_LIBRARY_SEARCH_SYSTEM32,
                )
            }
        } else {
            module
        };
        if module.is_null() {
            return None;
        }
        // SAFETY: `module` is a loaded module and the name is a NUL-terminated
        // ASCII export name. `GetProcAddress` never dereferences invalid
        // pointers beyond the NUL terminator.
        let proc = unsafe { GetProcAddress(module, c"CreateAppContainerToken".as_ptr().cast()) };
        let proc = proc?;
        // SAFETY: the export has the documented `userenv.dll` C ABI. The
        // signature is declared above and only this exact export is coerced.
        Some(unsafe {
            std::mem::transmute::<unsafe extern "system" fn() -> isize, CreateAppContainerTokenFn>(
                proc,
            )
        })
    });
    resolved.ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::Unsupported,
            "userenv.dll does not export CreateAppContainerToken; the AppContainer backend is unavailable",
        )
    })
}

fn wide(value: &OsStr) -> Vec<u16> {
    value.encode_wide().chain(std::iter::once(0)).collect()
}

fn hresult(error: i32) -> io::Error {
    io::Error::from_raw_os_error(error)
}

/// One per-command AppContainer profile. Deleting it on Drop removes the
/// package identity; the SID allocation is released with `LocalFree`.
pub struct AppContainerProfile {
    name: String,
    sid: PSID,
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
        let mut capabilities: Vec<SID_AND_ATTRIBUTES> = Vec::new();
        if allow_network {
            let sid_w = wide(OsStr::new(INTERNET_CLIENT_SID));
            let mut sid: PSID = std::ptr::null_mut();
            // SAFETY: `sid_w` is NUL-terminated and `sid` receives an
            // allocated SID owned by this frame.
            if unsafe { ConvertStringSidToSidW(sid_w.as_ptr(), &mut sid) } == 0 {
                return Err(io::Error::last_os_error());
            }
            capabilities.push(SID_AND_ATTRIBUTES {
                Sid: sid,
                Attributes: SE_GROUP_ENABLED,
            });
        }
        let mut sid: PSID = std::ptr::null_mut();
        let capability_ptr = if capabilities.is_empty() {
            std::ptr::null()
        } else {
            capabilities.as_ptr()
        };
        // SAFETY: the name is NUL-terminated; `capabilities` is a live array of
        // `count` entries (or null with count 0); `sid` is an out-param.
        let result = unsafe {
            CreateAppContainerProfile(
                wide_name.as_ptr(),
                wide_name.as_ptr(),
                wide_name.as_ptr(),
                capability_ptr,
                capabilities.len() as u32,
                &mut sid,
            )
        };
        for capability in capabilities {
            // SAFETY: each SID was allocated by ConvertStringSidToSidW.
            unsafe { LocalFree(capability.Sid) };
        }
        if result < 0 {
            return Err(hresult(result));
        }
        Ok(Self { name, sid })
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

    /// A primary token whose lowbox SID is this profile's AppContainer SID.
    pub fn token(&self) -> io::Result<HANDLE> {
        let create_token = create_app_container_token_fn()?;
        let mut token: HANDLE = std::ptr::null_mut();
        // SAFETY: the SID is live for this profile's lifetime; `token` is an
        // out-param. A null source token selects this process's token.
        let result = unsafe { create_token(std::ptr::null_mut(), self.sid, &mut token) };
        if result < 0 || token.is_null() {
            return Err(hresult(if result < 0 { result } else { -2147467259 }));
        }
        Ok(token)
    }
}

impl Drop for AppContainerProfile {
    fn drop(&mut self) {
        let name = wide(OsStr::new(&self.name));
        // SAFETY: the name is NUL-terminated; deleting a profile is safe and
        // idempotent for cleanup.
        unsafe {
            DeleteAppContainerProfile(name.as_ptr());
            LocalFree(self.sid);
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

/// Whether this host can create an AppContainer profile and mint its token.
/// Probed once: the probe creates and deletes a real profile and resolves the
/// token export, so a host that claims support has already exercised both
/// halves of the launcher's path.
pub fn appcontainer_supported() -> bool {
    static SUPPORTED: OnceLock<bool> = OnceLock::new();
    *SUPPORTED.get_or_init(|| {
        AppContainerProfile::create(false).is_ok() && create_app_container_token_fn().is_ok()
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_profile_name_stays_within_the_appcontainer_limit() {
        let name = format!("Leveler.Review.{}.{}", std::process::id(), u128::MAX);
        assert!(name.len() <= 64, "{name}");
    }
}
