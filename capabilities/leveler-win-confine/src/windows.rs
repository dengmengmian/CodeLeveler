//! The Win32 half of [`crate`]. Every `unsafe` block in the workspace's
//! Windows write confinement lives here or in the `leveler-confine` binary.

use std::ffi::{OsStr, OsString};
use std::io;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::Path;
use std::ptr::{null, null_mut};

use windows_sys::Wdk::Storage::FileSystem::{
    FILE_RENAME_INFORMATION, FileRenameInformation, NtSetInformationFile,
};
use windows_sys::Win32::Foundation::{
    ERROR_SUCCESS, GENERIC_READ, GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE, LocalFree,
    RtlNtStatusToDosError,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSidToSidW, GetNamedSecurityInfoW, GetSecurityInfo,
    SE_FILE_OBJECT, SetNamedSecurityInfoW, SetSecurityInfo,
};
use windows_sys::Win32::Security::{
    ACE_HEADER, ACL, ACL_REVISION, AddAccessAllowedAceEx, AddMandatoryAce, CONTAINER_INHERIT_ACE,
    DACL_SECURITY_INFORMATION, EqualSid, GetAce, GetLengthSid, GetSecurityDescriptorControl,
    InitializeAcl, InitializeSecurityDescriptor, LABEL_SECURITY_INFORMATION, OBJECT_INHERIT_ACE,
    PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, SE_DACL_PROTECTED,
    SECURITY_ATTRIBUTES, SECURITY_DESCRIPTOR, SYSTEM_MANDATORY_LABEL_ACE,
    SetSecurityDescriptorControl, SetSecurityDescriptorDacl, TOKEN_INFORMATION_CLASS,
    UNPROTECTED_DACL_SECURITY_INFORMATION,
};
use windows_sys::Win32::Storage::FileSystem::{
    CREATE_NEW, CreateFileW, DELETE, FILE_ATTRIBUTE_NORMAL, FILE_BASIC_INFO,
    FILE_DISPOSITION_FLAG_DELETE, FILE_DISPOSITION_FLAG_IGNORE_READONLY_ATTRIBUTE,
    FILE_DISPOSITION_FLAG_POSIX_SEMANTICS, FILE_DISPOSITION_INFO_EX, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_ID_INFO, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
    FileBasicInfo, FileDispositionInfoEx, FileIdInfo, GetDriveTypeW, GetFileInformationByHandleEx,
    GetVolumeInformationByHandleW, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
    OPEN_EXISTING, ReplaceFileW, SetFileInformationByHandle,
};
use windows_sys::Win32::System::IO::IO_STATUS_BLOCK;
use windows_sys::Win32::System::WindowsProgramming::DRIVE_REMOTE;

use crate::{FileObjectIdentity, IntegrityLabel};

/// `SYSTEM_MANDATORY_LABEL_ACE_TYPE`. windows-sys exposes it only as part of
/// the ACE union constants, so name it once here.
const SYSTEM_MANDATORY_LABEL_ACE_TYPE: u8 = 0x11;

/// `SYSTEM_MANDATORY_LABEL_NO_WRITE_UP` — the mandatory policy that denies a
/// lower-integrity subject write access. Reads are never denied by it.
const SYSTEM_MANDATORY_LABEL_NO_WRITE_UP: u32 = 0x1;

fn wide(path: &Path) -> Vec<u16> {
    OsStr::new(path)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

pub(crate) type RawHandle = HANDLE;

/// A `CreateFileW` handle closed on every return path.
struct OwnedHandle(HANDLE);

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if self.0 != INVALID_HANDLE_VALUE && !self.0.is_null() {
            // SAFETY: the handle came from CreateFileW and is owned here.
            unsafe { windows_sys::Win32::Foundation::CloseHandle(self.0) };
        }
    }
}

fn win32_error(context: &str, code: u32) -> io::Error {
    io::Error::new(
        io::Error::from_raw_os_error(code as i32).kind(),
        format!("{context}: {}", io::Error::from_raw_os_error(code as i32)),
    )
}

/// Refuse volumes whose file id is not the filesystem's persistent identity.
///
/// NTFS and ReFS keep a file id stable across a rename and allocate a new one
/// when the object is replaced. The FAT family reuses directory-entry slots,
/// and a network share's id is the server's to recycle, so neither can prove
/// the incarnation a grant was bound to.
fn require_persistent_file_ids(handle: HANDLE) -> io::Result<()> {
    let mut serial = 0u32;
    let mut maximum_component = 0u32;
    let mut flags = 0u32;
    let mut filesystem = [0u16; 64];
    // SAFETY: the handle is live; every out-parameter points at writable
    // storage, and the filesystem buffer is its own length.
    let ok = unsafe {
        GetVolumeInformationByHandleW(
            handle,
            std::ptr::null_mut(),
            0,
            &mut serial,
            &mut maximum_component,
            &mut flags,
            filesystem.as_mut_ptr(),
            filesystem.len() as u32,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    let len = filesystem
        .iter()
        .position(|unit| *unit == 0)
        .unwrap_or(filesystem.len());
    let filesystem = String::from_utf16_lossy(&filesystem[..len]);
    if filesystem.eq_ignore_ascii_case("NTFS") || filesystem.eq_ignore_ascii_case("ReFS") {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            format!("filesystem `{filesystem}` does not provide persistent file ids"),
        ))
    }
}

/// A local volume reachable through a drive letter. UNC shares and device
/// namespaces are refused: their ids are not the local disk's to prove.
fn require_local_drive(path: &Path) -> io::Result<()> {
    use std::path::{Component, Prefix};
    let prefix = path.components().find_map(|component| match component {
        Component::Prefix(prefix) => Some(prefix.kind()),
        _ => None,
    });
    let root = match prefix {
        Some(Prefix::Disk(letter)) | Some(Prefix::VerbatimDisk(letter)) => {
            wide(Path::new(&format!("{}:\\", char::from(letter))))
        }
        Some(Prefix::UNC(_, _))
        | Some(Prefix::VerbatimUNC(_, _))
        | Some(Prefix::DeviceNS(_))
        | Some(Prefix::Verbatim(_)) => {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "network and device-namespace paths have no local persistent file id",
            ));
        }
        None => {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "a relative path cannot prove which volume holds the object",
            ));
        }
    };
    // SAFETY: `root` is a NUL-terminated drive-root string.
    let drive_type = unsafe { GetDriveTypeW(root.as_ptr()) };
    if drive_type == DRIVE_REMOTE {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "network shares have no local persistent file id",
        ));
    }
    Ok(())
}

pub(crate) fn file_identity_at(path: &Path) -> io::Result<FileObjectIdentity> {
    require_local_drive(path)?;
    let path_w = wide(path);
    // SAFETY: `path_w` is NUL-terminated; the returned handle is owned by
    // `owned` and closed on every path. FILE_FLAG_BACKUP_SEMANTICS is what
    // lets the same call open a directory; reparse points are followed so the
    // identity is the object the path reaches.
    let handle = unsafe {
        CreateFileW(
            path_w.as_ptr(),
            FILE_READ_ATTRIBUTES,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            std::ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS,
            std::ptr::null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    let owned = OwnedHandle(handle);
    file_identity_of_handle(owned.0)
}

pub(crate) fn file_identity_of_handle(handle: HANDLE) -> io::Result<FileObjectIdentity> {
    require_persistent_file_ids(handle)?;
    let mut id = FILE_ID_INFO {
        VolumeSerialNumber: 0,
        FileId: windows_sys::Win32::Storage::FileSystem::FILE_ID_128 {
            Identifier: [0u8; 16],
        },
    };
    // SAFETY: the handle is live and `id` is exactly the structure the class
    // expects for FileIdInfo.
    let ok = unsafe {
        GetFileInformationByHandleEx(
            handle,
            FileIdInfo,
            (&mut id as *mut FILE_ID_INFO).cast(),
            std::mem::size_of::<FILE_ID_INFO>() as u32,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut basic: FILE_BASIC_INFO = unsafe { std::mem::zeroed() };
    // SAFETY: same live handle; `basic` is FILE_BASIC_INFO for FileBasicInfo.
    let ok = unsafe {
        GetFileInformationByHandleEx(
            handle,
            FileBasicInfo,
            (&mut basic as *mut FILE_BASIC_INFO).cast(),
            std::mem::size_of::<FILE_BASIC_INFO>() as u32,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(FileObjectIdentity {
        volume_serial: id.VolumeSerialNumber,
        file_id: id.FileId.Identifier,
        creation_time: basic.CreationTime as u64,
    })
}

/// An owned `PSID` from `ConvertStringSidToSidW`, freed on drop.
struct OwnedSid(PSID);

impl OwnedSid {
    fn parse(text: &str) -> io::Result<Self> {
        let wide: Vec<u16> = OsStr::new(text)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let mut sid: PSID = null_mut();
        // SAFETY: `wide` is a NUL-terminated UTF-16 buffer that outlives the
        // call; `sid` receives a LocalAlloc'd SID this type owns and frees.
        let ok = unsafe { ConvertStringSidToSidW(wide.as_ptr(), &mut sid) };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(sid))
    }
}

impl Drop for OwnedSid {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: the pointer came from ConvertStringSidToSidW (LocalAlloc).
            unsafe { LocalFree(self.0) };
        }
    }
}

/// A security descriptor from `GetNamedSecurityInfoW`, freed on drop. The SACL
/// it hands back points INTO this allocation, so the descriptor must outlive
/// every read of it.
struct OwnedSecurityDescriptor(*mut std::ffi::c_void);

impl Drop for OwnedSecurityDescriptor {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: the pointer came from GetNamedSecurityInfoW (LocalAlloc).
            unsafe { LocalFree(self.0) };
        }
    }
}

fn sid_to_string(sid: PSID) -> io::Result<String> {
    let mut text: *mut u16 = null_mut();
    // SAFETY: `sid` points into a live security descriptor; `text` receives a
    // LocalAlloc'd string this function copies and frees before returning.
    let ok = unsafe { ConvertSidToStringSidW(sid, &mut text) };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: ConvertSidToStringSidW returns a NUL-terminated UTF-16 string.
    let len = unsafe {
        let mut len = 0usize;
        while *text.add(len) != 0 {
            len += 1;
        }
        len
    };
    // SAFETY: `text[..len]` is the string body, still allocated.
    let owned = OsString::from_wide(unsafe { std::slice::from_raw_parts(text, len) });
    // SAFETY: `text` came from ConvertSidToStringSidW (LocalAlloc).
    unsafe { LocalFree(text.cast()) };
    Ok(owned.to_string_lossy().into_owned())
}

pub(crate) fn read_label(path: &Path) -> io::Result<IntegrityLabel> {
    let path_w = wide(path);
    let mut sacl: *mut ACL = null_mut();
    let mut descriptor: *mut std::ffi::c_void = null_mut();
    // SAFETY: `path_w` is NUL-terminated; the out-params are owned below.
    let status = unsafe {
        GetNamedSecurityInfoW(
            path_w.as_ptr(),
            SE_FILE_OBJECT,
            LABEL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            null_mut(),
            &mut sacl,
            &mut descriptor,
        )
    };
    if status != ERROR_SUCCESS {
        return Err(win32_error(
            &format!("read integrity label of {}", path.display()),
            status,
        ));
    }
    let _descriptor = OwnedSecurityDescriptor(descriptor);
    if sacl.is_null() {
        return Ok(IntegrityLabel::Inherited);
    }
    // SAFETY: `sacl` points into the live descriptor.
    let count = unsafe { (*sacl).AceCount } as u32;
    for index in 0..count {
        let mut ace: *mut std::ffi::c_void = null_mut();
        // SAFETY: `index` is below AceCount for this live ACL.
        if unsafe { GetAce(sacl, index, &mut ace) } == 0 {
            continue;
        }
        // SAFETY: GetAce returned a live ACE inside the descriptor.
        let header = unsafe { *(ace as *const ACE_HEADER) };
        if header.AceType != SYSTEM_MANDATORY_LABEL_ACE_TYPE {
            continue;
        }
        let label = ace as *const SYSTEM_MANDATORY_LABEL_ACE;
        // SAFETY: the ACE is a SYSTEM_MANDATORY_LABEL_ACE; its SID starts at
        // `SidStart` and lives inside the same allocation.
        let (mask, sid) = unsafe { ((*label).Mask, std::ptr::addr_of!((*label).SidStart)) };
        return Ok(IntegrityLabel::Explicit {
            sid: sid_to_string(sid as PSID)?,
            ace_flags: header.AceFlags,
            mask,
        });
    }
    Ok(IntegrityLabel::Inherited)
}

/// Write `label` onto `path`. `None` clears the label (an empty SACL), which is
/// how an object goes back to having no explicit level.
fn write_label(path: &Path, label: Option<(&str, u8, u32)>) -> io::Result<()> {
    let mut path_w = wide(path);
    let mut buffer: Vec<u8>;
    let acl_ptr: *const ACL = match label {
        Some((sid_text, ace_flags, mask)) => {
            let sid = OwnedSid::parse(sid_text)?;
            // SAFETY: `sid.0` is a valid SID for the lifetime of `sid`.
            let sid_len = unsafe { GetLengthSid(sid.0) } as usize;
            // ACL header + the label ACE, whose trailing `SidStart` field
            // already accounts for the first 4 SID bytes.
            let size = std::mem::size_of::<ACL>()
                + std::mem::size_of::<SYSTEM_MANDATORY_LABEL_ACE>()
                + sid_len
                - std::mem::size_of::<u32>();
            buffer = vec![0u8; size];
            let acl = buffer.as_mut_ptr() as *mut ACL;
            // SAFETY: `buffer` is `size` bytes of writable storage for the ACL.
            if unsafe { InitializeAcl(acl, size as u32, ACL_REVISION) } == 0 {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: `acl` was just initialized with room for this one ACE.
            let added =
                unsafe { AddMandatoryAce(acl, ACL_REVISION, ace_flags as u32, mask, sid.0) };
            if added == 0 {
                return Err(io::Error::last_os_error());
            }
            acl as *const ACL
        }
        None => {
            let size = std::mem::size_of::<ACL>();
            buffer = vec![0u8; size];
            let acl = buffer.as_mut_ptr() as *mut ACL;
            // SAFETY: `buffer` is exactly one empty ACL header.
            if unsafe { InitializeAcl(acl, size as u32, ACL_REVISION) } == 0 {
                return Err(io::Error::last_os_error());
            }
            acl as *const ACL
        }
    };

    // SAFETY: `path_w` is NUL-terminated and `acl_ptr` points at the ACL built
    // above, which outlives the call.
    let status = unsafe {
        SetNamedSecurityInfoW(
            path_w.as_mut_ptr(),
            SE_FILE_OBJECT,
            LABEL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            null(),
            acl_ptr,
        )
    };
    if status != ERROR_SUCCESS {
        return Err(win32_error(
            &format!("set integrity label of {}", path.display()),
            status,
        ));
    }
    Ok(())
}

pub(crate) fn apply_low(path: &Path) -> io::Result<IntegrityLabel> {
    apply(path, crate::LOW_INTEGRITY_SID)
}

pub(crate) fn apply_medium(path: &Path) -> io::Result<IntegrityLabel> {
    apply(path, crate::MEDIUM_INTEGRITY_SID)
}

/// Apply `sid` with `NO_WRITE_UP` and return the label `path` had. Stale
/// inheritance cannot be skipped the way the Low root path can: a protected
/// file may already carry a Low label inherited from its parent, and the whole
/// point of this call is to override exactly that.
fn apply(path: &Path, sid: &str) -> io::Result<IntegrityLabel> {
    // Inheritable so files and directories created inside the object inherit
    // the same level. A file does not use the inherit flags: they say what new
    // children get, and a file has none.
    let flags = if path.is_dir() {
        (OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE) as u8
    } else {
        0
    };
    let desired = (sid, flags, SYSTEM_MANDATORY_LABEL_NO_WRITE_UP);
    let previous = read_label(path)?;
    let already = matches!(
        &previous,
        IntegrityLabel::Explicit { sid: current, ace_flags, mask }
            if current == desired.0 && *ace_flags == desired.1 && *mask == desired.2
    );
    if !already {
        write_label(path, Some(desired))?;
    }
    Ok(previous)
}

pub(crate) fn restore(path: &Path, previous: &IntegrityLabel) -> io::Result<()> {
    match previous {
        IntegrityLabel::Inherited => write_label(path, None),
        IntegrityLabel::Explicit {
            sid,
            ace_flags,
            mask,
        } => write_label(path, Some((sid, *ace_flags, *mask))),
    }
}

// ---------------------------------------------------------------------------
// Owner-only state directories and object validation.
//
// The persistent Execution Host keeps its durable records (spawn intents, task
// archive, ready endpoint) in a state directory. Unix requires a 0700
// directory owned by the effective user and refuses symlinks. Windows has no
// mode bits, so the equivalent invariant is an owner-only DACL: the directory
// and the files in it are accessible only to the current user, SYSTEM and the
// Administrators group, with inheritance protected (no inherited Everyone /
// Users / Authenticated Users ACEs), and no reparse point stands where the
// directory should be.
// ---------------------------------------------------------------------------

/// `FILE_ALL_ACCESS` — every file right, used for the owner-only DACL.
const FILE_ALL_ACCESS: u32 = 0x001F_01FF;

/// A SID taken from the current process token, copied into its own allocation.
struct TokenSid(PSID);

impl Drop for TokenSid {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: the SID was allocated with GetTokenInformation into a
            // Vec, then copied here with CopySid; LocalAlloc owns it.
            unsafe { LocalFree(self.0) };
        }
    }
}

/// Copy one SID out of the current process token.
///
/// `sid_of` reads the SID pointer out of the information class's structure:
/// `TOKEN_USER` and `TOKEN_OWNER` place it at different offsets. `None` means
/// the token carries no SID for that class (Windows permits a null owner).
fn token_sid(
    class: TOKEN_INFORMATION_CLASS,
    sid_of: impl Fn(*const u8) -> PSID,
) -> io::Result<Option<TokenSid>> {
    use windows_sys::Win32::Security::{CopySid, GetTokenInformation, TOKEN_QUERY};
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    let mut token: HANDLE = INVALID_HANDLE_VALUE;
    // SAFETY: the pseudo-handle is valid; `token` is a live out-parameter.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let token = OwnedHandle(token);

    let mut needed = 0u32;
    // SAFETY: a zero-length query only reports the required size and fails
    // with ERROR_INSUFFICIENT_BUFFER, which is the documented probe.
    unsafe {
        GetTokenInformation(token.0, class, null_mut(), 0, &mut needed);
    }
    if needed == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut buffer = vec![0u8; needed as usize];
    // SAFETY: `buffer` is `needed` bytes, the exact size the API asked for.
    if unsafe {
        GetTokenInformation(
            token.0,
            class,
            buffer.as_mut_ptr().cast(),
            needed,
            &mut needed,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: a successful query wrote the class's structure at the start of
    // `buffer`; `sid_of` reads the SID it points at inside the same buffer,
    // which outlives the copy below.
    let sid = sid_of(buffer.as_ptr());
    if sid.is_null() {
        return Ok(None);
    }
    // SAFETY: `sid` is a valid SID inside `buffer`.
    let sid_len = unsafe { GetLengthSid(sid) } as usize;
    // SAFETY: LocalAlloc for the copy; freed by TokenSid.
    let owned: PSID = unsafe {
        windows_sys::Win32::System::Memory::LocalAlloc(
            windows_sys::Win32::System::Memory::LMEM_FIXED,
            sid_len,
        )
    } as PSID;
    if owned.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: both SIDs are valid; `owned` has exactly `sid_len` bytes.
    if unsafe { CopySid(sid_len as u32, owned, sid) } == 0 {
        // SAFETY: `owned` came from LocalAlloc above.
        unsafe { LocalFree(owned) };
        return Err(io::Error::last_os_error());
    }
    Ok(Some(TokenSid(owned)))
}

fn current_user_sid() -> io::Result<TokenSid> {
    use windows_sys::Win32::Security::{TOKEN_USER, TokenUser};

    // SAFETY: a successful TokenUser query wrote a TOKEN_USER at the start of
    // the buffer passed to `sid_of`.
    token_sid(TokenUser, |buffer| unsafe {
        (*(buffer as *const TOKEN_USER)).User.Sid
    })?
    .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "process token has no user SID"))
}

/// The SID Windows assigns as owner to objects this process creates.
///
/// A UAC-elevated process keeps its user SID, but the token's default owner is
/// `BUILTIN\Administrators`, so Windows stamps that group on the objects it
/// creates. The state directory stays private to the interposed user through
/// its DACL, which names the user SID; both identities are therefore valid
/// owners of an object this principal created.
fn current_owner_sid() -> io::Result<Option<TokenSid>> {
    use windows_sys::Win32::Security::{TOKEN_OWNER, TokenOwner};

    // SAFETY: a successful TokenOwner query wrote a TOKEN_OWNER at the start
    // of the buffer passed to `sid_of`.
    token_sid(TokenOwner, |buffer| unsafe {
        (*(buffer as *const TOKEN_OWNER)).Owner
    })
}

fn sid_equals(a: PSID, b: PSID) -> bool {
    // SAFETY: both pointers reference valid SIDs for the caller's lifetime.
    !a.is_null() && !b.is_null() && unsafe { windows_sys::Win32::Security::EqualSid(a, b) } != 0
}

/// Whether `attributes` name a reparse point (symlink, junction, mount point).
fn is_reparse_point(attributes: u32) -> bool {
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
    attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

fn file_attributes(path: &Path) -> io::Result<u32> {
    use windows_sys::Win32::Storage::FileSystem::GetFileAttributesW;
    const INVALID_FILE_ATTRIBUTES: u32 = u32::MAX;
    let wide = wide(path);
    // SAFETY: `wide` is NUL-terminated and outlives the call.
    let attributes = unsafe { GetFileAttributesW(wide.as_ptr()) };
    if attributes == INVALID_FILE_ATTRIBUTES {
        return Err(io::Error::last_os_error());
    }
    Ok(attributes)
}

/// Build an owner-only, inheritance-protected ACL in `storage`.
///
/// The ACL grants full access to the current user, SYSTEM and the
/// Administrators group. It carries no inheritable grants from a parent: every
/// caller that installs it also marks the DACL protected.
fn owner_only_acl(storage: &mut [u8]) -> io::Result<*mut ACL> {
    let user = current_user_sid()?;
    let system = OwnedSid::parse("S-1-5-18")?;
    let administrators = OwnedSid::parse("S-1-5-32-544")?;
    let sids = [user.0, system.0, administrators.0];
    let acl_size = storage.len();
    let acl = storage.as_mut_ptr() as *mut ACL;
    // SAFETY: `storage` is `acl_size` writable bytes.
    if unsafe { InitializeAcl(acl, acl_size as u32, ACL_REVISION) } == 0 {
        return Err(io::Error::last_os_error());
    }
    for sid in sids {
        // SAFETY: the ACL has room for every ACE (sized by the caller); `sid`
        // is live.
        if unsafe {
            AddAccessAllowedAceEx(
                acl,
                ACL_REVISION,
                CONTAINER_INHERIT_ACE | OBJECT_INHERIT_ACE,
                FILE_ALL_ACCESS,
                sid,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(acl)
}

/// Writable-storage size for an ACL with three full-access SIDs.
fn owner_only_acl_size() -> io::Result<usize> {
    let user = current_user_sid()?;
    let system = OwnedSid::parse("S-1-5-18")?;
    let administrators = OwnedSid::parse("S-1-5-32-544")?;
    let sids = [user.0, system.0, administrators.0];
    Ok(std::mem::size_of::<ACL>()
        + sids
            .iter()
            .map(|sid| {
                8 + std::mem::size_of::<u32>() * 2
                    // SAFETY: every `sid` is a live SID.
                    + unsafe { GetLengthSid(*sid) } as usize
            })
            .sum::<usize>()
        + 32)
}

/// Build and install an owner-only, inheritance-protected DACL on `path`.
fn apply_private_dacl(path: &Path) -> io::Result<()> {
    use windows_sys::Win32::Security::Authorization::{SE_FILE_OBJECT, SetNamedSecurityInfoW};
    use windows_sys::Win32::Security::{
        DACL_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION,
    };

    let mut storage = vec![0u8; owner_only_acl_size()?];
    let acl = owner_only_acl(&mut storage)?;
    let mut path_w = wide(path);
    // SAFETY: `path_w` is NUL-terminated; `acl` outlives the call.
    let status = unsafe {
        SetNamedSecurityInfoW(
            path_w.as_mut_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            acl,
            null(),
        )
    };
    if status != ERROR_SUCCESS {
        return Err(win32_error(
            &format!("set owner-only DACL on {}", path.display()),
            status,
        ));
    }
    Ok(())
}

/// `ACCESS_ALLOWED_ACE_TYPE`. windows-sys exports ACE structs, but not this
/// discriminator constant on every feature set.
const ACCESS_ALLOWED_ACE_TYPE: u8 = 0x00;

/// Refuse any security descriptor that is not owner-only.
fn validate_private_security(path: &Path) -> io::Result<()> {
    use windows_sys::Win32::Security::Authorization::{GetNamedSecurityInfoW, SE_FILE_OBJECT};
    use windows_sys::Win32::Security::{
        ACCESS_ALLOWED_ACE, DACL_SECURITY_INFORMATION, GetSecurityDescriptorOwner,
        OWNER_SECURITY_INFORMATION,
    };

    let user = current_user_sid()?;
    let token_owner = current_owner_sid()?;
    let mut dacl_ptr: *mut ACL = null_mut();
    let mut owner_ptr: PSID = null_mut();
    let mut descriptor: *mut std::ffi::c_void = null_mut();
    let mut path_w = wide(path);
    // SAFETY: `path_w` is NUL-terminated; the out-parameters are owned below.
    let status = unsafe {
        GetNamedSecurityInfoW(
            path_w.as_mut_ptr(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &mut owner_ptr,
            null_mut(),
            &mut dacl_ptr,
            null_mut(),
            &mut descriptor,
        )
    };
    if status != ERROR_SUCCESS {
        return Err(win32_error(
            &format!("read security descriptor of {}", path.display()),
            status,
        ));
    }
    let _descriptor = OwnedSecurityDescriptor(descriptor);
    let mut defaulted = 0i32;
    // SAFETY: the descriptor is live for the duration of this function.
    if unsafe { GetSecurityDescriptorOwner(descriptor, &mut owner_ptr, &mut defaulted) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let owned_by_this_principal = sid_equals(owner_ptr, user.0)
        || token_owner
            .as_ref()
            .is_some_and(|owner| sid_equals(owner_ptr, owner.0));
    if !owned_by_this_principal {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "state directory {} is not owned by the current user or the \
                 default owner of its process token",
                path.display()
            ),
        ));
    }
    if dacl_ptr.is_null() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "state directory {} has a null DACL (every principal has access)",
                path.display()
            ),
        ));
    }
    let system = OwnedSid::parse("S-1-5-18")?;
    let administrators = OwnedSid::parse("S-1-5-32-544")?;
    let creator_owner = OwnedSid::parse("S-1-3-0")?;
    let owner_rights = OwnedSid::parse("S-1-3-4")?;
    // SAFETY: `dacl_ptr` points into the live descriptor.
    let count = unsafe { (*dacl_ptr).AceCount } as u32;
    let mut saw_user = false;
    for index in 0..count {
        let mut ace: *mut std::ffi::c_void = null_mut();
        // SAFETY: `index` is below AceCount for this live ACL.
        if unsafe { GetAce(dacl_ptr, index, &mut ace) } == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("unreadable DACL entry on {}", path.display()),
            ));
        }
        // SAFETY: GetAce returned a live ACE inside the descriptor.
        let header = unsafe { *(ace as *const ACE_HEADER) };
        if header.AceType != ACCESS_ALLOWED_ACE_TYPE {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!(
                    "state directory {} has a non-allow ACE (type {})",
                    path.display(),
                    header.AceType
                ),
            ));
        }
        let allowed = ace as *const ACCESS_ALLOWED_ACE;
        // SAFETY: the ACE is an ACCESS_ALLOWED_ACE; its SID starts at `SidStart`.
        let sid = unsafe { std::ptr::addr_of!((*allowed).SidStart) } as PSID;
        let permitted = sid_equals(sid, user.0)
            || sid_equals(sid, system.0)
            || sid_equals(sid, administrators.0)
            || sid_equals(sid, creator_owner.0)
            || sid_equals(sid, owner_rights.0);
        if !permitted {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!(
                    "state directory {} grants access to a principal other than \
                     its owner, SYSTEM or Administrators ({})",
                    path.display(),
                    sid_to_string(sid).unwrap_or_else(|_| "unknown SID".into())
                ),
            ));
        }
        if sid_equals(sid, user.0) {
            saw_user = true;
        }
    }
    if !saw_user {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "state directory {} does not grant its owner access",
                path.display()
            ),
        ));
    }
    Ok(())
}

/// Create (if needed) and validate an owner-only state directory.
///
/// The directory is created with a protected owner-only DACL when it is
/// missing. An existing directory is validated, never silently rewritten: an
/// insecure pre-existing directory is refused, exactly like the Unix 0700
/// check.
pub(crate) fn secure_private_state_dir(path: &Path) -> io::Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) => {
            // Rust reports a junction as a reparse-point symlink; either way,
            // an object that redirects the path is never the state directory.
            if metadata.file_type().is_symlink() {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    format!("state directory {} is a reparse point", path.display()),
                ));
            }
            if !metadata.is_dir() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("state directory {} is not a directory", path.display()),
                ));
            }
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            std::fs::create_dir_all(path)?;
            let attributes = file_attributes(path)?;
            if is_reparse_point(attributes) {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    format!("state directory {} is a reparse point", path.display()),
                ));
            }
            apply_private_dacl(path)?;
        }
        Err(error) => return Err(error),
    }
    let attributes = file_attributes(path)?;
    if is_reparse_point(attributes) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("state directory {} is a reparse point", path.display()),
        ));
    }
    validate_private_security(path)
}

/// Validate one file inside a state directory: not a reparse point, owned by
/// the current user, and reachable only through an owner-only DACL.
pub(crate) fn verify_private_state_file(path: &Path) -> io::Result<()> {
    let metadata = std::fs::symlink_metadata(path)?;
    if metadata.file_type().is_symlink() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("{} is a reparse point", path.display()),
        ));
    }
    if !metadata.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{} is not a regular file", path.display()),
        ));
    }
    let attributes = file_attributes(path)?;
    if is_reparse_point(attributes) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("{} is a reparse point", path.display()),
        ));
    }
    validate_private_security(path)
}

/// Apply the owner-only DACL to one existing regular file and verify it.
///
/// `SetNamedSecurityInfoW` is path-based, so callers must already have
/// established that the path is not a reparse point and is the object they
/// mean to protect. The validation below repeats that check on the current
/// metadata; the caller's own write path remains the authority for identity.
pub(crate) fn secure_private_file(path: &Path) -> io::Result<()> {
    let metadata = std::fs::symlink_metadata(path)?;
    if metadata.file_type().is_symlink() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("{} is a reparse point", path.display()),
        ));
    }
    if !metadata.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{} is not a regular file", path.display()),
        ));
    }
    if is_reparse_point(file_attributes(path)?) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("{} is a reparse point", path.display()),
        ));
    }
    apply_private_dacl(path)?;
    validate_private_security(path)
}

/// Create a new regular file whose owner-only DACL exists from the moment the
/// object becomes visible.
///
/// `CreateFileW` receives the security descriptor in `SECURITY_ATTRIBUTES`, so
/// the kernel applies it atomically with object creation. The DACL is marked
/// protected: inheritable grants on the parent directory are not merged in.
/// The file is opened with no sharing while the caller writes, and the handle
/// is returned for the caller to write, flush and close before any rename.
pub(crate) fn create_private_file(path: &Path) -> io::Result<std::fs::File> {
    create_private_file_with_access(path, GENERIC_READ | GENERIC_WRITE)
}

/// Create a privately protected staged file for a transactional replacement.
/// DELETE access lets the caller rename the open object by handle without
/// reopening it by path; the file still denies every other opener (share 0)
/// until the commit finishes.
pub(crate) fn create_private_file_for_replace(path: &Path) -> io::Result<std::fs::File> {
    create_private_file_with_access(path, GENERIC_READ | GENERIC_WRITE | DELETE)
}

fn create_private_file_with_access(path: &Path, access: u32) -> io::Result<std::fs::File> {
    use std::os::windows::io::FromRawHandle;

    let mut acl_storage = vec![0u8; owner_only_acl_size()?];
    let acl = owner_only_acl(&mut acl_storage)?;
    // SAFETY: a zeroed SECURITY_DESCRIPTOR is a valid uninitialized value for
    // InitializeSecurityDescriptor.
    let mut descriptor: SECURITY_DESCRIPTOR = unsafe { std::mem::zeroed() };
    // SECURITY_DESCRIPTOR_REVISION is 1.
    // SAFETY: `descriptor` is writable local storage.
    if unsafe { InitializeSecurityDescriptor(std::ptr::addr_of_mut!(descriptor).cast(), 1) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `descriptor` is live and `acl` outlives the call.
    if unsafe { SetSecurityDescriptorDacl(std::ptr::addr_of_mut!(descriptor).cast(), 1, acl, 0) }
        == 0
    {
        return Err(io::Error::last_os_error());
    }
    // Without an explicit protected flag the kernel merges inheritable ACEs
    // from the parent directory into the new file's DACL — exactly the
    // inheritance this function exists to prevent.
    // SAFETY: `descriptor` is live.
    if unsafe {
        SetSecurityDescriptorControl(
            std::ptr::addr_of_mut!(descriptor).cast(),
            SE_DACL_PROTECTED,
            SE_DACL_PROTECTED,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    let attributes = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: std::ptr::addr_of_mut!(descriptor).cast(),
        bInheritHandle: 0,
    };
    let path_w = wide(path);
    // SAFETY: both pointers are NUL-terminated / live for the call.
    let raw = unsafe {
        CreateFileW(
            path_w.as_ptr(),
            access,
            0,
            &attributes,
            CREATE_NEW,
            FILE_ATTRIBUTE_NORMAL,
            null_mut(),
        )
    };
    if raw == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    let handle = OwnedHandle(raw);
    if let Err(error) = validate_private_security(path) {
        drop(handle);
        let _ = std::fs::remove_file(path);
        return Err(error);
    }
    // SAFETY: the handle is a fresh CreateFileW handle owned by this function;
    // it is transferred to the File and never closed by OwnedHandle.
    let file = unsafe { std::fs::File::from_raw_handle(raw as std::os::windows::io::RawHandle) };
    std::mem::forget(handle);
    Ok(file)
}

/// Rename an already-open file to `new_name` inside the directory `parent`
/// without re-resolving the path. `NtSetInformationFile(FileRenameInformation)`
/// with `RootDirectory` is the documented NT relative rename: the kernel
/// resolves the destination against the held directory handle, so no ancestor
/// rename or junction swap can redirect it.
///
/// `replace = false` makes an existing destination fail with `AlreadyExists`
/// rather than overwriting it. The file handle needs `DELETE` access; neither
/// the source nor the destination directory needs delete sharing for the
/// caller's own handle-based operation.
pub(crate) fn rename_handle_within(
    parent: RawHandle,
    file: RawHandle,
    new_name: &OsStr,
    replace: bool,
) -> io::Result<()> {
    let name: Vec<u16> = new_name.encode_wide().collect();
    if name.is_empty()
        || name
            .iter()
            .any(|unit| *unit == b'/' as u16 || *unit == b'\\' as u16 || *unit == 0)
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "rename destination must be one path component",
        ));
    }
    let header = std::mem::offset_of!(FILE_RENAME_INFORMATION, FileName);
    let total = header + name.len() * 2 + 2;
    // u64 storage guarantees the alignment the structure requires.
    let mut aligned = vec![0u64; total.div_ceil(8)];
    let bytes = aligned.as_mut_ptr().cast::<u8>();
    let info = bytes.cast::<FILE_RENAME_INFORMATION>();
    // SAFETY: `aligned` owns enough zeroed, aligned storage for the fixed
    // header plus the encoded name (and a terminating NUL not in the length).
    unsafe {
        (*info).Anonymous.ReplaceIfExists = u8::from(replace);
        (*info).RootDirectory = parent;
        (*info).FileNameLength = (name.len() * 2) as u32;
        std::ptr::copy_nonoverlapping(
            name.as_ptr(),
            std::ptr::addr_of_mut!((*info).FileName).cast::<u16>(),
            name.len(),
        );
    }
    // SAFETY: zeroed IO_STATUS_BLOCK is a valid out-parameter.
    let mut iosb: IO_STATUS_BLOCK = unsafe { std::mem::zeroed() };
    // SAFETY: the handle is live, the buffer is valid for its whole length and
    // FileRenameInformation expects FILE_RENAME_INFORMATION.
    let status = unsafe {
        NtSetInformationFile(
            file,
            &mut iosb,
            bytes.cast(),
            total as u32,
            FileRenameInformation,
        )
    };
    if status < 0 {
        // SAFETY: pure status translation, no pointer input.
        let code = unsafe { RtlNtStatusToDosError(status) };
        return Err(io::Error::from_raw_os_error(code as i32));
    }
    Ok(())
}

/// Mark an open file for deletion (POSIX semantics: the name is detached
/// immediately; the object disappears when the last handle closes). Requires
/// DELETE access on the handle; the readonly attribute is ignored so a
/// replaced readonly original can be cleaned up by the same handle.
pub(crate) fn delete_file_handle(file: RawHandle) -> io::Result<()> {
    let info = FILE_DISPOSITION_INFO_EX {
        Flags: FILE_DISPOSITION_FLAG_DELETE
            | FILE_DISPOSITION_FLAG_POSIX_SEMANTICS
            | FILE_DISPOSITION_FLAG_IGNORE_READONLY_ATTRIBUTE,
    };
    // SAFETY: `file` is a live handle and `info` is the structure the class
    // expects for FileDispositionInfoEx.
    let ok = unsafe {
        SetFileInformationByHandle(
            file,
            FileDispositionInfoEx,
            (&info as *const FILE_DISPOSITION_INFO_EX).cast(),
            std::mem::size_of::<FILE_DISPOSITION_INFO_EX>() as u32,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Copy the source object's DACL (including its inheritance-protection state)
/// onto the destination object through their open handles. The reader handle
/// needs READ_CONTROL (included in GENERIC_READ); the writer handle needs
/// WRITE_DAC. A null source DACL is left alone rather than widening anything.
pub(crate) fn copy_handle_dacl(source: RawHandle, destination: RawHandle) -> io::Result<()> {
    let mut dacl: *mut ACL = null_mut();
    let mut descriptor: PSECURITY_DESCRIPTOR = null_mut();
    // SAFETY: both handles are live; out-parameters are local storage.
    let status = unsafe {
        GetSecurityInfo(
            source,
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            &mut dacl,
            null_mut(),
            &mut descriptor,
        )
    };
    if status != ERROR_SUCCESS {
        return Err(win32_error("read file DACL", status));
    }
    let _descriptor = OwnedSecurityDescriptor(descriptor);
    if dacl.is_null() {
        return Ok(());
    }
    let mut control = 0u16;
    let mut revision = 0u32;
    // SAFETY: the descriptor is live for the duration of this function.
    if unsafe { GetSecurityDescriptorControl(descriptor, &mut control, &mut revision) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let information = DACL_SECURITY_INFORMATION
        | if control & SE_DACL_PROTECTED != 0 {
            PROTECTED_DACL_SECURITY_INFORMATION
        } else {
            UNPROTECTED_DACL_SECURITY_INFORMATION
        };
    // SAFETY: `dacl` points into the live descriptor; the destination handle
    // is live and writable with WRITE_DAC.
    let status = unsafe {
        SetSecurityInfo(
            destination,
            SE_FILE_OBJECT,
            information,
            null_mut(),
            null_mut(),
            dacl,
            null_mut(),
        )
    };
    if status != ERROR_SUCCESS {
        return Err(win32_error("apply file DACL", status));
    }
    Ok(())
}

/// Rename `source` over `target` (or into a vacant name) with the source's
/// security descriptor intact.
///
/// `MoveFileExW` moves the directory entry, so the destination carries the
/// source's DACL. This was measured on Windows 11: `ReplaceFileW` preserves
/// the *replaced* file's DACL, which is the opposite and would reintroduce a
/// broad ACL on a private staged file. Callers must therefore use this rename
/// for credential writes and must tighten an existing destination first.
pub(crate) fn move_file(source: &Path, target: &Path, replace: bool) -> io::Result<()> {
    let mut flags = MOVEFILE_WRITE_THROUGH;
    if replace {
        flags |= MOVEFILE_REPLACE_EXISTING;
    }
    let source_w = wide(source);
    let target_w = wide(target);
    // SAFETY: both path buffers are NUL-terminated and live for the call.
    let ok = unsafe { MoveFileExW(source_w.as_ptr(), target_w.as_ptr(), flags) };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Commit `source` over an existing `target`, preserving the target's
/// security descriptor.
///
/// `MoveFileExW(REPLACE_EXISTING)` fails with `ERROR_ACCESS_DENIED` while
/// another handle keeps the target open — even one that allows delete sharing.
/// The secret write path holds a deny-write verification handle across the
/// commit so a concurrent writer cannot slip in, so it cannot use a move.
/// `ReplaceFileW` replaces the contents in place, which works with that
/// handle and keeps the target's already-private DACL.
pub(crate) fn replace_file(source: &Path, target: &Path) -> io::Result<()> {
    let target_w = wide(target);
    let source_w = wide(source);
    // SAFETY: both path buffers are NUL-terminated and live for the call; the
    // optional backup name and reserved parameters are null.
    let ok = unsafe {
        ReplaceFileW(
            target_w.as_ptr(),
            source_w.as_ptr(),
            null(),
            0,
            null(),
            null(),
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Access mask matching `icacls RX`: read and execute.
const APP_CONTAINER_READ_EXECUTE: u32 = 0x0012_00A9;
/// Access mask matching `icacls M`: read, write, execute and delete.
const APP_CONTAINER_MODIFY: u32 = 0x0013_01BF;
/// `INHERITED_ACE` ACE flag (an ACE copied from a parent container).
const INHERITED_ACE_FLAG: u8 = 0x10;

/// Build a DACL byte image from raw ACE bytes (already in canonical order).
fn build_dacl_bytes(aces: &[Vec<u8>]) -> io::Result<Vec<u8>> {
    let size: usize = 8 + aces.iter().map(Vec::len).sum::<usize>();
    if size > u16::MAX as usize {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("the resulting access control list would be {size} bytes (limit 65535)"),
        ));
    }
    let mut out = vec![0u8; size];
    out[0] = ACL_REVISION as u8;
    out[2..4].copy_from_slice(&(size as u16).to_ne_bytes());
    out[4..6].copy_from_slice(&(aces.len() as u16).to_ne_bytes());
    let mut offset = 8usize;
    for ace in aces {
        out[offset..offset + ace.len()].copy_from_slice(ace);
        offset += ace.len();
    }
    Ok(out)
}

/// Replace the DACL of `path` with `dacl_bytes`, preserving whether the DACL
/// is protected from inheritance. The file system propagates inheritable ACE
/// changes through existing children as part of the write.
fn apply_dacl_bytes(
    path: &Path,
    path_w: &mut [u16],
    dacl_bytes: &[u8],
    descriptor: PSECURITY_DESCRIPTOR,
) -> io::Result<()> {
    let mut control = 0u16;
    let mut revision = 0u32;
    // SAFETY: `descriptor` is a live security descriptor.
    if unsafe { GetSecurityDescriptorControl(descriptor, &mut control, &mut revision) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let information = DACL_SECURITY_INFORMATION
        | if control & SE_DACL_PROTECTED != 0 {
            PROTECTED_DACL_SECURITY_INFORMATION
        } else {
            UNPROTECTED_DACL_SECURITY_INFORMATION
        };
    // SAFETY: `path_w` is NUL-terminated; `dacl_bytes` begins with a complete
    // ACL header and lives for the call.
    let status = unsafe {
        SetNamedSecurityInfoW(
            path_w.as_mut_ptr(),
            SE_FILE_OBJECT,
            information,
            null_mut(),
            null_mut(),
            dacl_bytes.as_ptr().cast::<ACL>(),
            null(),
        )
    };
    if status != ERROR_SUCCESS {
        return Err(win32_error(
            &format!("set DACL on {}", path.display()),
            status,
        ));
    }
    Ok(())
}

struct DaclSnapshot {
    aces: Vec<(Vec<u8>, u8)>,
    descriptor: PSECURITY_DESCRIPTOR,
    _guard: OwnedSecurityDescriptor,
}

fn read_dacl_aces(path: &Path) -> io::Result<DaclSnapshot> {
    let path_w = wide(path);
    let mut dacl: *mut ACL = null_mut();
    let mut descriptor: PSECURITY_DESCRIPTOR = null_mut();
    // SAFETY: `path_w` is NUL-terminated; out-parameters are local storage;
    // `descriptor` owns the returned allocation, released on drop.
    let status = unsafe {
        GetNamedSecurityInfoW(
            path_w.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            &mut dacl,
            null_mut(),
            &mut descriptor,
        )
    };
    if status != ERROR_SUCCESS {
        return Err(win32_error(
            &format!("read DACL of {}", path.display()),
            status,
        ));
    }
    let guard = OwnedSecurityDescriptor(descriptor);
    let mut aces = Vec::new();
    if !dacl.is_null() {
        // SAFETY: `dacl` points into the live descriptor.
        let count = unsafe { (*dacl).AceCount } as u32;
        for index in 0..count {
            let mut ace: *mut std::ffi::c_void = null_mut();
            // SAFETY: `index` is below AceCount for this live ACL.
            if unsafe { GetAce(dacl, index, &mut ace) } == 0 {
                continue;
            }
            // SAFETY: the ACE header starts at `ace` and its AceSize covers the
            // whole ACE inside the same descriptor allocation.
            let header = unsafe { *(ace as *const ACE_HEADER) };
            if header.AceSize < 4 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("malformed ACE in the DACL of {}", path.display()),
                ));
            }
            // SAFETY: the slice is bounded by the ACE's own recorded size.
            let bytes =
                unsafe { std::slice::from_raw_parts(ace as *const u8, header.AceSize as usize) }
                    .to_vec();
            aces.push((bytes, header.AceType));
        }
    }
    Ok(DaclSnapshot {
        aces,
        descriptor,
        _guard: guard,
    })
}

/// Add a read/execute (or modify) ACE for `sid_text` to `path` without
/// removing any existing ACE. On a directory the ACE is inheritable, and the
/// write propagates it to existing children. On a plain file the ACE carries
/// no inheritance flags.
pub(crate) fn grant_sid_access(path: &Path, sid_text: &str, modify: bool) -> io::Result<()> {
    let sid = OwnedSid::parse(sid_text)?;
    let snapshot = read_dacl_aces(path)?;
    let is_dir = std::fs::metadata(path).is_ok_and(|metadata| metadata.is_dir());
    let inheritance = if is_dir {
        OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE
    } else {
        0
    };
    let mask = if modify {
        APP_CONTAINER_MODIFY
    } else {
        APP_CONTAINER_READ_EXECUTE
    };
    let mut already = false;
    let mut ordered: Vec<Vec<u8>> = Vec::with_capacity(snapshot.aces.len() + 1);
    let mut inserted = false;
    let make_ace = || -> io::Result<Vec<u8>> {
        let sid_len = unsafe { GetLengthSid(sid.0) } as usize;
        let ace_size = 8 + sid_len;
        let mut ace = vec![0u8; ace_size];
        ace[0] = ACCESS_ALLOWED_ACE_TYPE;
        ace[1] = inheritance as u8;
        ace[2..4].copy_from_slice(&(ace_size as u16).to_ne_bytes());
        ace[4..8].copy_from_slice(&mask.to_ne_bytes());
        // SAFETY: `sid.0` is a live SID of `sid_len` bytes and `ace` has room
        // for the SID starting at offset 8.
        unsafe {
            std::ptr::copy_nonoverlapping(sid.0.cast::<u8>(), ace.as_mut_ptr().add(8), sid_len);
        }
        Ok(ace)
    };
    for (bytes, ace_type) in &snapshot.aces {
        let flags = bytes.get(1).copied().unwrap_or(0);
        let inherited = flags & INHERITED_ACE_FLAG != 0;
        if !inherited && !inserted && *ace_type == ACCESS_ALLOWED_ACE_TYPE && bytes.len() >= 8 {
            // SAFETY: bytes has at least the ACE header plus the mask; the SID
            // starts at offset 8 and stays inside this ACE.
            let ace_sid = unsafe { bytes.as_ptr().add(8).cast_mut().cast::<std::ffi::c_void>() };
            // SAFETY: both SIDs are live.
            if unsafe { EqualSid(ace_sid, sid.0) } != 0 {
                let existing = u32::from_ne_bytes(bytes[4..8].try_into().unwrap());
                if existing & mask == mask {
                    already = true;
                }
            }
        }
        if inherited && !inserted {
            ordered.push(make_ace()?);
            inserted = true;
        }
        ordered.push(bytes.clone());
    }
    if already {
        return Ok(());
    }
    if !inserted {
        ordered.push(make_ace()?);
    }
    let dacl_bytes = build_dacl_bytes(&ordered)?;
    let mut path_w = wide(path);
    apply_dacl_bytes(path, &mut path_w, &dacl_bytes, snapshot.descriptor)
}

/// Remove every allow/deny ACE for `sid_text` from `path`'s DACL. Used both to
/// undo a grant and to repair a grant a killed launcher left behind. A path
/// that no longer exists is already clean.
pub(crate) fn revoke_sid_access(path: &Path, sid_text: &str) -> io::Result<()> {
    let sid = OwnedSid::parse(sid_text)?;
    let snapshot = match read_dacl_aces(path) {
        Ok(value) => value,
        Err(error) if matches!(error.raw_os_error(), Some(2) | Some(3)) => return Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    let mut kept: Vec<Vec<u8>> = Vec::with_capacity(snapshot.aces.len());
    let mut removed = false;
    for (bytes, ace_type) in &snapshot.aces {
        let is_sid_ace = matches!(*ace_type, 0x00 | 0x01) && bytes.len() >= 8;
        if is_sid_ace {
            // SAFETY: the ACE has an 8-byte header and its SID starts at offset 8.
            let ace_sid = unsafe { bytes.as_ptr().add(8).cast_mut().cast::<std::ffi::c_void>() };
            // SAFETY: both SIDs are live.
            if unsafe { EqualSid(ace_sid, sid.0) } != 0 {
                removed = true;
                continue;
            }
        }
        kept.push(bytes.clone());
    }
    if !removed {
        return Ok(());
    }
    let dacl_bytes = build_dacl_bytes(&kept)?;
    let mut path_w = wide(path);
    apply_dacl_bytes(path, &mut path_w, &dacl_bytes, snapshot.descriptor)
}

/// Whether `path`'s DACL contains any allow/deny ACE for `sid_text`.
#[cfg(test)]
pub(crate) fn acl_contains_sid(path: &Path, sid_text: &str) -> io::Result<bool> {
    let sid = OwnedSid::parse(sid_text)?;
    let snapshot = read_dacl_aces(path)?;
    Ok(snapshot.aces.iter().any(|(bytes, ace_type)| {
        matches!(*ace_type, 0x00 | 0x01) && bytes.len() >= 8 && {
            // SAFETY: the ACE has an 8-byte header and its SID at offset 8.
            let ace_sid = unsafe { bytes.as_ptr().add(8).cast_mut().cast::<std::ffi::c_void>() };
            // SAFETY: both SIDs are live.
            (unsafe { EqualSid(ace_sid, sid.0) }) != 0
        }
    }))
}

/// Try to take a non-blocking exclusive lock on `file` for a one-byte range.
/// Returns `Ok(false)` when another process or handle holds it.
pub(crate) fn try_lock_file_exclusive(file: &std::fs::File) -> io::Result<bool> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        LOCKFILE_EXCLUSIVE_LOCK, LOCKFILE_FAIL_IMMEDIATELY, LockFileEx,
    };
    use windows_sys::Win32::System::IO::OVERLAPPED;
    // SAFETY: a zeroed OVERLAPPED is the documented initial value for an
    // asynchronous-range request anchored at offset 0.
    let mut overlapped: OVERLAPPED = unsafe { std::mem::zeroed() };
    // SAFETY: `file` is a live handle and `overlapped` is a valid writable
    // structure for the duration of the call.
    let locked = unsafe {
        LockFileEx(
            file.as_raw_handle(),
            LOCKFILE_EXCLUSIVE_LOCK | LOCKFILE_FAIL_IMMEDIATELY,
            0,
            1,
            0,
            &mut overlapped,
        )
    };
    if locked != 0 {
        return Ok(true);
    }
    let error = io::Error::last_os_error();
    // ERROR_LOCK_VIOLATION (33) means a live holder has the range locked.
    if error.raw_os_error() == Some(33) || error.kind() == io::ErrorKind::WouldBlock {
        Ok(false)
    } else {
        Err(error)
    }
}

/// Open `pid` and read its creation time. `ERROR_INVALID_PARAMETER` means no
/// process with that id exists; any other failure is not proof of absence.
pub(crate) fn process_creation_time(pid: u32) -> io::Result<u64> {
    use windows_sys::Win32::System::Threading::{
        GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    // SAFETY: `OpenProcess` only takes a pid and a right mask.
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if handle.is_null() {
        return Err(io::Error::last_os_error());
    }
    let handle = OwnedHandle(handle);
    let mut creation: windows_sys::Win32::Foundation::FILETIME =
        // SAFETY: a zeroed FILETIME is a valid "unset" value.
        unsafe { std::mem::zeroed() };
    let mut exit: windows_sys::Win32::Foundation::FILETIME = unsafe { std::mem::zeroed() };
    let mut kernel: windows_sys::Win32::Foundation::FILETIME = unsafe { std::mem::zeroed() };
    let mut user: windows_sys::Win32::Foundation::FILETIME = unsafe { std::mem::zeroed() };
    // SAFETY: the handle is live; every out-parameter is local storage.
    if unsafe { GetProcessTimes(handle.0, &mut creation, &mut exit, &mut kernel, &mut user) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(((creation.dwHighDateTime as u64) << 32) | creation.dwLowDateTime as u64)
}

/// Whether `pid` currently names a live (not terminated) process.
///
/// A terminated process object can stay queryable while a handle keeps it
/// alive; its exit code is what distinguishes "still running" from "exited,
/// not yet reaped". `ERROR_INVALID_PARAMETER` means the id names nothing.
pub(crate) fn process_is_running(pid: u32) -> io::Result<bool> {
    /// `STILL_ACTIVE` — the exit code a running process reports.
    const STILL_ACTIVE: u32 = 259;
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    // SAFETY: `OpenProcess` only takes a pid and a right mask.
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if handle.is_null() {
        return Err(io::Error::last_os_error());
    }
    let handle = OwnedHandle(handle);
    let mut code = 0u32;
    // SAFETY: the handle is live; `code` is local storage.
    if unsafe { GetExitCodeProcess(handle.0, &mut code) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(code == STILL_ACTIVE)
}

// ---------------------------------------------------------------------------
// Process-tree boundary.
//
// A persistent owner (the Execution Host) must not leave children behind when
// it dies abruptly. Per-task Job Objects with kill-on-drop only run their drop
// code on a graceful exit; `TerminateProcess` (taskkill, a crash, a supervisor
// hard stop) runs no destructors at all. The kernel guarantee that survives an
// abrupt death is `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`: the job itself kills
// every member when its last handle closes, and the process's handle table is
// destroyed by the kernel when the process dies.
//
// The owner therefore puts *itself* into such a job at startup. Windows assigns
// every descendant of a job member to the same job automatically, so the whole
// tree is covered without a per-spawn race. The handle is held by the owner for
// its lifetime; the runtime that launched the owner never holds it, which is
// exactly why the owner can outlive that runtime.
// ---------------------------------------------------------------------------

/// A live kill-on-close Job Object binding the current process and its tree.
///
/// The write scope is process-lifetime by construction: dropping the value
/// closes the job handle and terminates every member, including this process.
/// Owners keep it in scope for as long as they should exist.
pub struct ProcessTreeJob {
    job: OwnedHandle,
}

// SAFETY: the job is an exclusively owned Windows kernel handle. Handles are
// not thread-affine, and the owning future only moves the job between executor
// threads; there is no thread-local state or aliasing in this wrapper. Drop
// closes the handle on whichever thread releases it.
unsafe impl Send for ProcessTreeJob {}

impl ProcessTreeJob {
    /// Create the job, opt into kill-on-close, and join this process to it.
    ///
    /// Failing here is a real inability to guarantee tree cleanup; callers
    /// that own persistent children must refuse to start instead of running
    /// with a weaker boundary.
    pub fn adopt_current_process() -> io::Result<Self> {
        Self::adopt_process(std::process::id())
    }
    /// Join `pid` to a fresh kill-on-close job instead of this process.
    pub fn adopt_process(pid: u32) -> io::Result<Self> {
        use windows_sys::Win32::System::JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
            SetInformationJobObject,
        };
        use windows_sys::Win32::System::Threading::{
            GetCurrentProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SET_QUOTA,
            PROCESS_TERMINATE,
        };

        // SAFETY: both arguments may be null; the call allocates a fresh job.
        let job = unsafe { CreateJobObjectW(null(), null()) };
        if job.is_null() {
            return Err(io::Error::last_os_error());
        }
        let job = OwnedHandle(job);
        let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION =
            // SAFETY: all-zero is the documented "no limits" start state.
            unsafe { std::mem::zeroed() };
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        // SAFETY: `limits` is exactly the size the class expects.
        if unsafe {
            SetInformationJobObject(
                job.0,
                JobObjectExtendedLimitInformation,
                std::ptr::addr_of!(limits).cast(),
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        let process = if pid == std::process::id() {
            // SAFETY: the pseudo-handle names this process.
            unsafe { GetCurrentProcess() }
        } else {
            // SAFETY: `OpenProcess` only takes a pid and a right mask.
            let handle = unsafe {
                OpenProcess(
                    PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SET_QUOTA | PROCESS_TERMINATE,
                    0,
                    pid,
                )
            };
            if handle.is_null() {
                return Err(io::Error::last_os_error());
            }
            handle
        };
        let process_owned = pid != std::process::id();
        let attached = unsafe { AssignProcessToJobObject(job.0, process) };
        let error = io::Error::last_os_error();
        if process_owned {
            // SAFETY: the handle was opened above and is owned here.
            unsafe { windows_sys::Win32::Foundation::CloseHandle(process) };
        }
        if attached == 0 {
            return Err(error);
        }
        Ok(Self { job })
    }

    /// The raw job handle, for callers that need to query or terminate it.
    pub fn raw(&self) -> HANDLE {
        self.job.0
    }
}

impl Drop for ProcessTreeJob {
    fn drop(&mut self) {
        // `OwnedHandle` closes the last handle here, which is what triggers
        // KILL_ON_JOB_CLOSE. When the process dies abruptly the kernel
        // performs the same close itself, so no destructor has to run for the
        // tree to be terminated.
        let _ = &self.job;
    }
}

// ---------------------------------------------------------------------------
// Delete/rename fence.
//
// Mandatory Integrity Control denies *write-up* content changes but does not
// govern deletion: NTFS checks the parent directory's label for delete, so a
// Low-labelled workspace lets a Low child delete or replace a Medium-labelled
// file. The one unprivileged OS mechanism that prevents this is a sharing
// fence: a trusted process holds an open handle on the protected object
// without FILE_SHARE_DELETE. Any later open that asks for DELETE access — the
// first step of delete, rename, and replace — fails with a sharing violation,
// while reads and writes through other handles remain possible (the fence
// shares read and write on purpose: it must not mask the integrity label's
// content denial or block the trusted runtime's own writes).
//
// Renaming a *directory* is not blocked by a handle on the directory itself;
// NTFS refuses it while a file inside is open with the same fence, so the
// caller fences the protected files inside, not just the directory.
// ---------------------------------------------------------------------------

/// An open handle that denies delete sharing on one filesystem object.
///
/// Hold it for the lifetime of the confined command. Dropping it re-allows
/// delete/rename; the handle is process-local and cannot be closed by the
/// confined child.
pub struct PathGuard {
    /// Held for its Drop; never read after construction.
    _handle: OwnedHandle,
}

// SAFETY: a file handle is a process-wide kernel object. It may be closed from
// any thread of the owning process; no thread-affine state is stored.
unsafe impl Send for PathGuard {}

// SAFETY: sharing `&PathGuard` exposes no handle value and performs no I/O;
// the handle is closed only by the owning value's drop.
unsafe impl Sync for PathGuard {}

impl std::fmt::Debug for PathGuard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PathGuard").finish_non_exhaustive()
    }
}

fn open_guard(path: &Path) -> io::Result<PathGuard> {
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_READ_ATTRIBUTES, FILE_SHARE_READ,
        FILE_SHARE_WRITE, OPEN_EXISTING,
    };
    const SYNCHRONIZE: u32 = 0x0010_0000;
    let path_w = wide(path);
    // The fence must request real data-read access. A handle opened only for
    // FILE_READ_ATTRIBUTES (with or without SYNCHRONIZE) is not consulted by
    // the delete-sharing check on Windows 11 — measured: `del` and `ren`
    // succeed with such a handle open. GENERIC_READ makes every DELETE open
    // fail with a sharing violation while still allowing writes through other
    // handles (the integrity label is the content boundary).
    const GENERIC_READ: u32 = 0x8000_0000;
    let _ = (FILE_READ_ATTRIBUTES, SYNCHRONIZE);
    let access = GENERIC_READ;
    // SAFETY: `path_w` is NUL-terminated; the returned handle is owned by
    // `PathGuard` and closed on drop. No security attributes are requested.
    let handle = unsafe {
        CreateFileW(
            path_w.as_ptr(),
            access,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            std::ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS,
            std::ptr::null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        let error = std::io::Error::last_os_error();
        return Err(io::Error::new(
            error.kind(),
            format!("open delete fence on {}: {error}", path.display()),
        ));
    }
    Ok(PathGuard {
        _handle: OwnedHandle(handle),
    })
}

/// Build the NUL-terminated UTF-16 command line for `command` (program first).
/// MSVC argv quoting matches `std::process::Command`; `cmd.exe`'s own tail is
/// emitted verbatim (see [`crate::cmd_tail_start`]).
pub(crate) fn build_command_line(command: &[OsString]) -> Vec<u16> {
    let lossy: Vec<String> = command
        .get(1..)
        .unwrap_or_default()
        .iter()
        .map(|argument| argument.to_string_lossy().into_owned())
        .collect();
    let program = command
        .first()
        .map(|program| program.to_string_lossy().into_owned())
        .unwrap_or_default();
    let tail = crate::cmd_tail_start(&program, &lossy).map(|index| index + 1);

    let mut line: Vec<u16> = Vec::new();
    for (index, argument) in command.iter().enumerate() {
        if index > 0 {
            line.push(u16::from(b' '));
        }
        if let Some(tail_start) = tail {
            if index < tail_start {
                append_argument(&mut line, argument, index == 0);
            } else if index == tail_start {
                // The cmd tail is one script; join its arguments and protect a
                // script that starts with a quoted program path from cmd's
                // outer-quote stripping (see `cmd_tail_script`).
                let mut script: Vec<u16> = Vec::new();
                for (position, part) in command[index..].iter().enumerate() {
                    if position > 0 {
                        script.push(u16::from(b' '));
                    }
                    script.extend(part.encode_wide());
                }
                let starts_with_quote = script
                    .iter()
                    .copied()
                    .find(|unit| *unit != u16::from(b' ') && *unit != u16::from(b'\t'))
                    .is_some_and(|unit| unit == u16::from(b'"'));
                if starts_with_quote {
                    line.push(u16::from(b'"'));
                }
                line.extend(script);
                if starts_with_quote {
                    line.push(u16::from(b'"'));
                }
            }
        } else {
            append_argument(&mut line, argument, index == 0);
        }
    }
    line.push(0);
    line
}

fn append_argument(line: &mut Vec<u16>, argument: &OsStr, force_quotes: bool) {
    let units: Vec<u16> = argument.encode_wide().collect();
    let quote = force_quotes
        || units.is_empty()
        || units
            .iter()
            .any(|unit| *unit == u16::from(b' ') || *unit == u16::from(b'\t'));
    if quote {
        line.push(u16::from(b'"'));
    }
    let mut backslashes = 0usize;
    for unit in units {
        if unit == u16::from(b'\\') {
            backslashes += 1;
        } else {
            if unit == u16::from(b'"') {
                line.extend(std::iter::repeat_n(u16::from(b'\\'), backslashes + 1));
            }
            backslashes = 0;
        }
        line.push(unit);
    }
    if quote {
        line.extend(std::iter::repeat_n(u16::from(b'\\'), backslashes));
        line.push(u16::from(b'"'));
    }
}

/// Open a delete-sharing fence on one file or directory.
pub(crate) fn guard_path(path: &Path) -> io::Result<PathGuard> {
    open_guard(path)
}
