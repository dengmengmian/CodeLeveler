//! `leveler-confine` — the Windows write-confinement launcher.
//!
//! The macOS and Linux sandboxes are argv wrappers (`sandbox-exec`, `bwrap`),
//! so `leveler-execution` confines a command by rewriting its argv and then
//! spawning it the one ordinary way. Windows has no such wrapper in the box,
//! and a token cannot be handed to `std::process::Command`, so this binary is
//! that wrapper: it lowers its own token to Low integrity and launches the real
//! command under it. Foreground and background commands therefore share one
//! spawn path, one Job Object and one confinement — the shape the other two
//! platforms already have.
//!
//! The Low-integrity mode confines writes only (Mandatory Integrity Control
//! denies write-up, never read-up). Writes land only where the caller has
//! labelled a write root Low (see
//! `leveler_win_confine::apply_low_integrity_label`).
//!
//! The `--appcontainer` mode is the read-confined seat: it creates a
//! per-command AppContainer profile (no network capability unless the frozen
//! scope allows it), grants that package SID access to exactly the host's read
//! and write roots, launches under the profile's package SID with the
//! documented `PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES` process attribute,
//! and removes the grants and profile when the child exits.
//!
//! Usage: `leveler-confine -- <program> [args...]` or
//! `leveler-confine --appcontainer [--deny-network] [--read-root PATH]...
//!   [--write-root PATH]... -- <program> [args...]`. The child inherits this
//! process's stdio, working directory and environment, and its exact exit code
//! is re-raised here.

#[cfg(not(windows))]
fn main() {
    eprintln!("leveler-confine: Windows-only; this host confines writes with seatbelt/bwrap");
    std::process::exit(2);
}

#[cfg(windows)]
fn main() {
    windows_main::run()
}

#[cfg(windows)]
mod windows_main {
    use std::ffi::{OsStr, OsString};
    use std::os::windows::ffi::OsStrExt;
    use std::path::{Path, PathBuf};
    use std::ptr::{null, null_mut};

    use leveler_win_confine::command_line;
    use windows_sys::Win32::Foundation::{
        HANDLE, HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE, SetHandleInformation,
    };
    use windows_sys::Win32::Security::Authorization::ConvertStringSidToSidW;
    use windows_sys::Win32::Security::{
        DuplicateTokenEx, GetLengthSid, SECURITY_ATTRIBUTES, SID_AND_ATTRIBUTES,
        SecurityImpersonation, SetTokenInformation, TOKEN_ADJUST_DEFAULT, TOKEN_ALL_ACCESS,
        TOKEN_ASSIGN_PRIMARY, TOKEN_DUPLICATE, TOKEN_MANDATORY_LABEL, TOKEN_QUERY,
        TokenIntegrityLevel, TokenPrimary,
    };
    use windows_sys::Win32::System::Console::GetStdHandle;
    use windows_sys::Win32::System::Threading::ExitProcess;
    use windows_sys::Win32::System::Threading::{
        CREATE_UNICODE_ENVIRONMENT, CreateProcessAsUserW, GetCurrentProcess, GetExitCodeProcess,
        INFINITE, OpenProcessToken, PROCESS_INFORMATION, STARTF_USESTDHANDLES, STARTUPINFOW,
        WaitForSingleObject,
    };

    /// `SE_GROUP_INTEGRITY`.
    const SE_GROUP_INTEGRITY: u32 = 0x20;
    /// Exit code for "the launcher could not start the command at all".
    const LAUNCH_FAILED: u32 = 127;

    /// The read-confined launcher mode. It is a separate mode because an
    /// AppContainer is a different mechanism from Low integrity: the package
    /// SID carries the network capability (none for `NetworkScope::None`) and
    /// the DACL grants are what make the authorized roots readable.
    mod appcontainer_main {
        use std::ffi::OsString;
        use std::path::{Path, PathBuf};
        use std::ptr::{null, null_mut};

        use windows_sys::Win32::Foundation::{
            CloseHandle, HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE, SetHandleInformation,
        };
        use windows_sys::Win32::Security::{SECURITY_CAPABILITIES, SID_AND_ATTRIBUTES};
        use windows_sys::Win32::System::Console::GetStdHandle;
        use windows_sys::Win32::System::Threading::{
            CREATE_UNICODE_ENVIRONMENT, CreateProcessW, DeleteProcThreadAttributeList,
            EXTENDED_STARTUPINFO_PRESENT, GetExitCodeProcess, INFINITE,
            InitializeProcThreadAttributeList, PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES,
            PROCESS_INFORMATION, STARTF_USESTDHANDLES, STARTUPINFOEXW, UpdateProcThreadAttribute,
            WaitForSingleObject,
        };

        use leveler_win_confine::appcontainer::{
            AppContainerProfile, GrantSession, grant_root, recover_stale_grants, revoke_root,
        };
        use leveler_win_confine::command_line;

        use super::{LAUNCH_FAILED, resolve_executable, wide};

        /// `SE_GROUP_ENABLED`.
        const SE_GROUP_ENABLED: u32 = 0x0000_0004;

        /// Usage:
        /// `leveler-confine --appcontainer [--deny-network]
        ///    [--read-root PATH]... [--write-root PATH]... -- PROGRAM [ARGS]...`
        pub(super) fn run(args: &[OsString]) -> ! {
            let mut read_roots: Vec<PathBuf> = Vec::new();
            let mut write_roots: Vec<PathBuf> = Vec::new();
            let mut deny_network = false;
            let mut index = 0usize;
            while index < args.len() {
                match args[index].to_str() {
                    Some("--deny-network") => {
                        deny_network = true;
                        index += 1;
                    }
                    Some("--read-root") | Some("--write-root") => {
                        let write = args[index] == "--write-root";
                        let Some(value) = args.get(index + 1) else {
                            fail("--read-root/--write-root needs a path");
                        };
                        if write {
                            write_roots.push(PathBuf::from(value));
                        } else {
                            read_roots.push(PathBuf::from(value));
                        }
                        index += 2;
                    }
                    Some("--") => {
                        index += 1;
                        break;
                    }
                    _ => fail("unknown --appcontainer option"),
                }
            }
            let command = &args[index..];
            let Some(program) = command.first() else {
                fail("--appcontainer needs -- PROGRAM [ARGS]...");
            };
            let Some(executable) = resolve_executable(Path::new(program)) else {
                fail(&format!(
                    "cannot find the program `{}` on PATH",
                    program.to_string_lossy()
                ));
            };

            // A previous launcher killed mid-command may have left ACL grants
            // behind. Revoke them before minting a new SID; a live launcher's
            // journal is locked and skipped. Fail closed when the records
            // cannot be read or repaired.
            if let Err(error) = recover_stale_grants() {
                fail(&format!(
                    "cannot recover stale AppContainer grants: {error}"
                ));
            }

            let profile = match AppContainerProfile::create(!deny_network) {
                Ok(profile) => profile,
                Err(error) => fail(&format!("cannot create an AppContainer profile: {error}")),
            };
            let sid = profile.sid_string();
            if sid.is_empty() {
                fail("cannot render the AppContainer SID");
            }
            // Classify roots before granting: a path named as both read and
            // write is granted modify access once, and paths already readable
            // through the default package DACL need no ACE at all.
            let mut plan: Vec<(PathBuf, bool)> = Vec::new();
            for root in &read_roots {
                if !needs_acl(root) {
                    continue;
                }
                if !plan.iter().any(|(existing, _)| existing == root) {
                    plan.push((root.clone(), false));
                }
            }
            for root in &write_roots {
                if !needs_acl(root) {
                    continue;
                }
                match plan.iter_mut().find(|(existing, _)| existing == root) {
                    Some(slot) => slot.1 = true,
                    None => plan.push((root.clone(), true)),
                }
            }
            // Write the durable grant record BEFORE the first ACE exists: a
            // kill after this point leaves enough evidence to revoke the SID,
            // and the live lock keeps recovery from racing this process.
            let session = if plan.is_empty() {
                None
            } else {
                match GrantSession::begin(profile.name(), &sid, &plan) {
                    Ok(session) => Some(session),
                    Err(error) => {
                        drop(profile);
                        fail(&format!(
                            "cannot record the AppContainer grant journal: {error}"
                        ));
                    }
                }
            };
            let rollback = |granted: &[PathBuf], session: Option<GrantSession>| {
                for root in granted.iter().rev() {
                    let _ = revoke_root(root, &sid);
                }
                if let Some(session) = session {
                    session.discard();
                }
            };
            let mut granted: Vec<PathBuf> = Vec::new();
            for (root, modify) in &plan {
                if let Err(error) = grant_root(root, &sid, *modify) {
                    rollback(&granted, session);
                    drop(profile);
                    fail(&format!(
                        "cannot grant the AppContainer access to {}: {error}",
                        root.display()
                    ));
                }
                granted.push(root.clone());
            }

            let mut capability_entries: Vec<SID_AND_ATTRIBUTES> = profile
                .capabilities()
                .iter()
                .map(|sid| SID_AND_ATTRIBUTES {
                    Sid: *sid,
                    Attributes: SE_GROUP_ENABLED,
                })
                .collect();
            let security = SECURITY_CAPABILITIES {
                AppContainerSid: profile.sid(),
                Capabilities: if capability_entries.is_empty() {
                    null_mut()
                } else {
                    capability_entries.as_mut_ptr()
                },
                CapabilityCount: capability_entries.len() as u32,
                Reserved: 0,
            };

            // The documented launch path: a process attribute list carrying
            // the package SID and capabilities, then CreateProcessW with
            // EXTENDED_STARTUPINFO_PRESENT. The undocumented token export is
            // not used: current Windows builds moved it to KernelBase and the
            // old three-argument call faults instead of failing.
            let mut attribute_size = 0usize;
            // SAFETY: the first call only asks for the required buffer size.
            unsafe { InitializeProcThreadAttributeList(null_mut(), 1, 0, &mut attribute_size) };
            if attribute_size == 0 {
                rollback(&granted, session);
                drop(profile);
                fail("cannot size the AppContainer process attribute list");
            }
            let words = attribute_size.div_ceil(std::mem::size_of::<u128>());
            let mut attribute_storage = vec![0u128; words];
            let attributes = attribute_storage.as_mut_ptr().cast::<std::ffi::c_void>();
            // SAFETY: `attributes` points at `attribute_size` bytes of aligned
            // storage; `security` and `capability_entries` outlive the launch.
            if unsafe { InitializeProcThreadAttributeList(attributes, 1, 0, &mut attribute_size) }
                == 0
            {
                rollback(&granted, session);
                drop(profile);
                fail(&format!(
                    "cannot initialize the AppContainer process attribute list: {}",
                    std::io::Error::last_os_error()
                ));
            }
            // SAFETY: `attributes` is initialized; `security` is live for the
            // duration of the launch and the API copies its value.
            if unsafe {
                UpdateProcThreadAttribute(
                    attributes,
                    0,
                    PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES as usize,
                    std::ptr::addr_of!(security).cast(),
                    std::mem::size_of::<SECURITY_CAPABILITIES>(),
                    null_mut(),
                    null(),
                )
            } == 0
            {
                // SAFETY: the list was initialized above.
                unsafe { DeleteProcThreadAttributeList(attributes) };
                rollback(&granted, session);
                drop(profile);
                fail(&format!(
                    "cannot attach the AppContainer capabilities: {}",
                    std::io::Error::last_os_error()
                ));
            }

            let mut command_line = command_line(command);
            let executable_w = wide(executable.as_os_str());
            let mut startup: STARTUPINFOEXW = unsafe { std::mem::zeroed() };
            startup.StartupInfo.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
            startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
            startup.StartupInfo.hStdInput = std_handle(-10);
            startup.StartupInfo.hStdOutput = std_handle(-11);
            startup.StartupInfo.hStdError = std_handle(-12);
            startup.lpAttributeList = attributes;
            let mut info: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
            // SAFETY: every pointer below is a live NUL-terminated buffer
            // owned by this frame; `info` receives the new process and thread
            // handles. The attribute list and capability structures outlive
            // the call.
            let spawned = unsafe {
                CreateProcessW(
                    executable_w.as_ptr(),
                    command_line.as_mut_ptr(),
                    null(),
                    null(),
                    1,
                    EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT,
                    null(),
                    null(),
                    &startup.StartupInfo,
                    &mut info,
                )
            };
            // SAFETY: the list was initialized above and is no longer needed.
            unsafe { DeleteProcThreadAttributeList(attributes) };
            if spawned == 0 {
                rollback(&granted, session);
                drop(profile);
                fail(&format!(
                    "cannot launch `{}` under the AppContainer: {}",
                    executable.display(),
                    std::io::Error::last_os_error()
                ));
            }
            // SAFETY: `info.hProcess` is the process just created.
            unsafe { WaitForSingleObject(info.hProcess, INFINITE) };
            let mut code: u32 = 0;
            // SAFETY: same live handle; `code` is a local out-param.
            unsafe { GetExitCodeProcess(info.hProcess, &mut code) };
            // SAFETY: both handles are owned by this frame.
            unsafe {
                CloseHandle(info.hThread);
                CloseHandle(info.hProcess);
            }
            let mut revoked_all = true;
            for root in granted.iter().rev() {
                if let Err(error) = revoke_root(root, &sid) {
                    revoked_all = false;
                    eprintln!(
                        "leveler-confine: could not revoke the AppContainer grant on {}: {error}",
                        root.display()
                    );
                }
            }
            match session {
                // Every ACE is gone: remove the durable record.
                Some(session) if revoked_all => session.finish(),
                // A revoke failed: leave the journal for the next recovery.
                Some(session) => drop(session),
                None => {}
            }
            drop(profile);
            // SAFETY: terminating this process is always sound.
            unsafe { windows_sys::Win32::System::Threading::ExitProcess(code) }
        }

        /// System and Program Files trees already grant the package SID read
        /// access through the default DACL. Adding an ACE there would require
        /// administrator rights and would be a long-lived change to the
        /// machine, which this backend must not make.
        fn needs_acl(path: &Path) -> bool {
            let Ok(canonical) = path.canonicalize() else {
                return false;
            };
            for name in ["SystemRoot", "ProgramFiles", "ProgramFiles(x86)"] {
                let Some(root) = std::env::var_os(name) else {
                    continue;
                };
                let root = PathBuf::from(root);
                let Ok(root) = root.canonicalize() else {
                    continue;
                };
                if canonical.starts_with(root) {
                    return false;
                }
            }
            true
        }

        fn std_handle(id: i32) -> windows_sys::Win32::Foundation::HANDLE {
            // SAFETY: GetStdHandle takes a well-known constant and returns a
            // handle this process already owns.
            let handle = unsafe { GetStdHandle(id as u32) };
            if !handle.is_null() && handle != INVALID_HANDLE_VALUE {
                // SAFETY: the handle is live and owned by this process.
                unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT) };
            }
            handle
        }

        fn fail(message: &str) -> ! {
            eprintln!("leveler-confine: {message}");
            // SAFETY: terminating this process is always sound.
            unsafe { windows_sys::Win32::System::Threading::ExitProcess(LAUNCH_FAILED) }
        }
    }

    pub(super) fn run() {
        let argv: Vec<OsString> = std::env::args_os().skip(1).collect();
        if argv
            .first()
            .is_some_and(|first| first == "--check-appcontainer")
        {
            std::process::exit(
                if leveler_win_confine::appcontainer::appcontainer_supported() {
                    0
                } else {
                    1
                },
            );
        }
        if argv.first().is_some_and(|first| first == "--appcontainer") {
            appcontainer_main::run(&argv[1..]);
        }
        let command: &[OsString] = match argv.first() {
            Some(first) if first == "--" => &argv[1..],
            _ => &argv[..],
        };
        let Some(program) = command.first() else {
            fail("usage: leveler-confine -- <program> [args...]");
        };

        let Some(executable) = resolve_executable(Path::new(program)) else {
            fail(&format!(
                "cannot find the program `{}` on PATH",
                program.to_string_lossy()
            ));
        };

        let token = match low_integrity_token() {
            Ok(token) => token,
            Err(message) => fail(&message),
        };

        let mut command_line = command_line(command);
        let executable_w = wide(executable.as_os_str());

        let mut startup: STARTUPINFOW = unsafe { std::mem::zeroed() };
        startup.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
        startup.dwFlags = STARTF_USESTDHANDLES;
        startup.hStdInput = std_handle(-10);
        startup.hStdOutput = std_handle(-11);
        startup.hStdError = std_handle(-12);
        let mut info: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };

        // SAFETY: every pointer below is a live, NUL-terminated buffer owned by
        // this frame; `info` receives the new process and thread handles.
        let spawned = unsafe {
            CreateProcessAsUserW(
                token,
                executable_w.as_ptr(),
                command_line.as_mut_ptr(),
                null::<SECURITY_ATTRIBUTES>(),
                null::<SECURITY_ATTRIBUTES>(),
                1, // inherit the stdio handles above
                CREATE_UNICODE_ENVIRONMENT,
                null(),
                null(),
                &startup,
                &mut info,
            )
        };
        if spawned == 0 {
            fail(&format!(
                "cannot launch `{}` under Low integrity: {}",
                executable.display(),
                std::io::Error::last_os_error()
            ));
        }

        // SAFETY: `info.hProcess` is the process just created.
        unsafe { WaitForSingleObject(info.hProcess, INFINITE) };
        let mut code: u32 = 0;
        // SAFETY: same live handle; `code` is a local out-param.
        unsafe { GetExitCodeProcess(info.hProcess, &mut code) };
        // Re-raise the child's exact status, including NTSTATUS-shaped codes
        // like 0xC0000005 that do not survive a round trip through i32.
        // SAFETY: terminating this process is always sound.
        unsafe { ExitProcess(code) }
    }

    /// One of this process's standard handles, marked inheritable so the child
    /// gets the same pipe. A handle that arrived here by inheritance usually is
    /// already, but "usually" is how a command silently loses its output.
    fn std_handle(id: i32) -> HANDLE {
        // SAFETY: GetStdHandle takes a well-known constant and returns a handle
        // this process already owns.
        let handle = unsafe { GetStdHandle(id as u32) };
        if !handle.is_null() && handle != INVALID_HANDLE_VALUE {
            // SAFETY: `handle` is a live handle owned by this process.
            unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT) };
        }
        handle
    }

    fn fail(message: &str) -> ! {
        eprintln!("leveler-confine: {message}");
        // SAFETY: terminating this process is always sound.
        unsafe { ExitProcess(LAUNCH_FAILED) }
    }

    fn wide(value: &OsStr) -> Vec<u16> {
        value.encode_wide().chain(std::iter::once(0)).collect()
    }

    /// Duplicate this process's token and lower it to Low integrity. Lowering
    /// needs no privilege, and a token derived this way is accepted by
    /// `CreateProcessAsUserW` without `SeAssignPrimaryTokenPrivilege`.
    fn low_integrity_token() -> Result<HANDLE, String> {
        let mut current: HANDLE = INVALID_HANDLE_VALUE;
        // SAFETY: `current` is a local out-param for our own process token.
        let opened = unsafe {
            OpenProcessToken(
                GetCurrentProcess(),
                TOKEN_DUPLICATE | TOKEN_QUERY | TOKEN_ASSIGN_PRIMARY | TOKEN_ADJUST_DEFAULT,
                &mut current,
            )
        };
        if opened == 0 {
            return Err(format!(
                "cannot open this process's token: {}",
                std::io::Error::last_os_error()
            ));
        }

        let mut lowered: HANDLE = INVALID_HANDLE_VALUE;
        // SAFETY: `current` is a live token handle; `lowered` is an out-param.
        let duplicated = unsafe {
            DuplicateTokenEx(
                current,
                TOKEN_ALL_ACCESS,
                null::<SECURITY_ATTRIBUTES>(),
                SecurityImpersonation,
                TokenPrimary,
                &mut lowered,
            )
        };
        if duplicated == 0 {
            return Err(format!(
                "cannot duplicate this process's token: {}",
                std::io::Error::last_os_error()
            ));
        }

        let sid_w = wide(OsStr::new(leveler_win_confine_low_sid()));
        let mut sid: *mut std::ffi::c_void = null_mut();
        // SAFETY: `sid_w` is NUL-terminated; `sid` receives an allocated SID
        // that stays valid until this process exits.
        if unsafe { ConvertStringSidToSidW(sid_w.as_ptr(), &mut sid) } == 0 {
            return Err(format!(
                "cannot build the Low integrity SID: {}",
                std::io::Error::last_os_error()
            ));
        }
        let label = TOKEN_MANDATORY_LABEL {
            Label: SID_AND_ATTRIBUTES {
                Sid: sid,
                Attributes: SE_GROUP_INTEGRITY,
            },
        };
        // SAFETY: `sid` is a live SID, so GetLengthSid reads a valid header.
        let size =
            std::mem::size_of::<TOKEN_MANDATORY_LABEL>() as u32 + unsafe { GetLengthSid(sid) };
        // SAFETY: `label` outlives the call and describes `size` bytes.
        let set = unsafe {
            SetTokenInformation(
                lowered,
                TokenIntegrityLevel,
                std::ptr::addr_of!(label).cast(),
                size,
            )
        };
        if set == 0 {
            return Err(format!(
                "cannot lower the token to Low integrity: {}",
                std::io::Error::last_os_error()
            ));
        }
        Ok(lowered)
    }

    fn leveler_win_confine_low_sid() -> &'static str {
        "S-1-16-4096"
    }

    /// Resolve `program` the way `std::process::Command` does — PATH and
    /// PATHEXT, never the working directory. A confined command runs with the
    /// agent-writable workspace as its cwd, so searching it would let a planted
    /// `cargo.exe` win over the real one.
    fn resolve_executable(program: &Path) -> Option<PathBuf> {
        let has_directory = program.components().count() > 1;
        let roots: Vec<PathBuf> = if has_directory {
            vec![PathBuf::new()]
        } else {
            std::env::var_os("PATH")
                .map(|value| std::env::split_paths(&value).collect())
                .unwrap_or_default()
        };
        let extensions: Vec<OsString> = if program.extension().is_some() {
            vec![OsString::new()]
        } else {
            std::env::var_os("PATHEXT")
                .map(|value| {
                    value
                        .to_string_lossy()
                        .split(';')
                        .filter(|part| !part.is_empty())
                        .map(OsString::from)
                        .collect()
                })
                .unwrap_or_else(|| {
                    [".COM", ".EXE", ".BAT", ".CMD"]
                        .into_iter()
                        .map(OsString::from)
                        .collect()
                })
        };
        for root in roots {
            let base = root.join(program);
            for extension in &extensions {
                let candidate = if extension.is_empty() {
                    base.clone()
                } else {
                    let mut name = base.clone().into_os_string();
                    name.push(extension);
                    PathBuf::from(name)
                };
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
        None
    }
}
