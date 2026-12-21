//! Make the installed Companion the macOS permission owner without introducing
//! a socket, a second worker PID, or a second copy of the request stream.
use anyhow::{Result, ensure};
use std::{ffi::CString, os::unix::ffi::OsStrExt, ptr};

unsafe extern "C" {
    fn responsibility_get_pid_responsible_for_pid(pid: libc::pid_t) -> libc::pid_t;
    fn responsibility_spawnattrs_setdisclaim(
        attr: *mut libc::posix_spawnattr_t,
        value: libc::c_int,
    ) -> libc::c_int;
    fn _NSGetEnviron() -> *mut *mut *mut libc::c_char;
}

pub(crate) fn caller_pid() -> Option<u32> {
    // SAFETY: these system queries take only process IDs. The result is a
    // navigation hint, never an authorization decision.
    let owner = unsafe { responsibility_get_pid_responsible_for_pid(libc::getppid()) };
    u32::try_from(owner).ok().filter(|id| *id > 0)
}

fn check(code: i32) -> std::io::Result<()> {
    if code == 0 {
        Ok(())
    } else {
        Err(std::io::Error::from_raw_os_error(code))
    }
}

const HOST: &str = "Leveler Companion.app/Contents/MacOS/leveler-desktop-host";

pub(crate) fn desktop_path() -> Result<std::path::PathBuf> {
    let exe = std::env::current_exe()?;
    if exe.ends_with(HOST) {
        return Ok(exe);
    }
    let dir = exe.parent().expect("current executable has a parent");
    let mut locations = vec![dir.to_owned()];
    if dir.ends_with("bin")
        && let Some(prefix) = dir.parent()
    {
        locations.push(prefix.join("libexec"));
        if let Some(home) = std::env::home_dir() {
            locations.push(home.join("Applications"));
        }
        locations.push("/Applications".into());
    }
    for location in locations {
        let host = location.join(HOST);
        if host.try_exists()? {
            ensure!(
                host.symlink_metadata()?.is_file(),
                "invalid Companion executable"
            );
            let resolved = host.canonicalize()?;
            ensure!(resolved.ends_with(HOST), "invalid Companion bundle");
            return Ok(resolved);
        }
    }
    Ok(exe)
}

pub(crate) fn enter() -> Result<()> {
    let path = desktop_path()?;
    if !path.ends_with(HOST) {
        return Ok(());
    }
    // SAFETY: the kernel returns the current process's responsibility owner.
    let owner = unsafe { responsibility_get_pid_responsible_for_pid(libc::getpid()) };
    if owner == std::process::id() as i32
        && std::env::current_exe()?.canonicalize()? == path.canonicalize()?
    {
        return Ok(());
    }
    const MARKER: &str = "--companion-reexec";
    ensure!(
        std::env::args_os().nth(1).as_deref() != Some(MARKER.as_ref()),
        "macOS did not assign desktop permissions to Leveler Companion"
    );
    let exe = CString::new(path.as_os_str().as_bytes())?;
    let args = std::iter::once(std::ffi::OsString::from(MARKER))
        .chain(std::env::args_os().skip(1))
        .map(|arg| CString::new(arg.as_bytes()))
        .collect::<Result<Vec<_>, _>>()?;
    let argv = std::iter::once(exe.as_ptr())
        .chain(args.iter().map(|arg| arg.as_ptr()))
        .map(|p| p.cast_mut())
        .chain(std::iter::once(ptr::null_mut()))
        .collect::<Vec<_>>();
    // SAFETY: before starting threads, argv storage and the system environment
    // remain live through spawn. SETEXEC replaces this process on success.
    // A failed spawn returns here with initialized attributes to destroy.
    unsafe {
        let mut attr = ptr::null_mut();
        check(libc::posix_spawnattr_init(&mut attr))?;
        let result = (|| {
            check(libc::posix_spawnattr_setflags(
                &mut attr,
                libc::POSIX_SPAWN_SETEXEC as i16,
            ))?;
            check(responsibility_spawnattrs_setdisclaim(&mut attr, 1))?;
            let mut pid = 0;
            check(libc::posix_spawn(
                &mut pid,
                exe.as_ptr(),
                ptr::null(),
                &attr,
                argv.as_ptr(),
                *_NSGetEnviron(),
            ))
        })();
        libc::posix_spawnattr_destroy(&mut attr);
        result?;
    }
    anyhow::bail!("macOS unexpectedly returned from Companion exec")
}
