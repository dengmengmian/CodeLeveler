//! A Windows pseudo-console (ConPTY) session for interactive user shells.
//!
//! This is the audited `unsafe` boundary for the Windows PTY substrate. The
//! session owns a ConPTY, its host-side pipes, the direct child process and a
//! kill-on-close Job Object binding the whole process tree. Dropping the last
//! reference terminates the job, closes the pseudo-console and releases every
//! handle; a runtime crash therefore leaves no console process behind.
//!
//! The child is created suspended, assigned to the job, and only then resumed,
//! so it can never spawn a descendant that escapes the job.

use std::ffi::{OsString, c_void};
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{FromRawHandle, RawHandle};
use std::path::PathBuf;
use std::ptr::{null, null_mut};
use std::sync::{Arc, Mutex};

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0};
use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
use windows_sys::Win32::System::Console::{
    COORD, ClosePseudoConsole, CreatePseudoConsole, HPCON, ResizePseudoConsole,
};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JobObjectBasicAccountingInformation, JobObjectExtendedLimitInformation,
    QueryInformationJobObject, SetInformationJobObject, TerminateJobObject,
};
use windows_sys::Win32::System::Pipes::CreatePipe;
use windows_sys::Win32::System::Threading::{
    CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT, CreateProcessW, DeleteProcThreadAttributeList,
    EXTENDED_STARTUPINFO_PRESENT, GetExitCodeProcess, INFINITE, InitializeProcThreadAttributeList,
    LPPROC_THREAD_ATTRIBUTE_LIST, PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE, PROCESS_INFORMATION,
    ResumeThread, STARTUPINFOEXW, TerminateProcess, UpdateProcThreadAttribute, WaitForSingleObject,
};

/// The parameters of one interactive pseudo-console execution.
#[derive(Debug, Clone)]
pub struct ConPtySpawn {
    pub program: String,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub env: Vec<(OsString, OsString)>,
    pub cols: u16,
    pub rows: u16,
}

/// A Win32 handle closed exactly once on drop.
struct OwnedHandle(HANDLE);

impl OwnedHandle {
    fn new(handle: HANDLE) -> io::Result<Self> {
        if handle.is_null() || handle == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(handle))
    }

    fn raw(&self) -> HANDLE {
        self.0
    }

    /// Hand the handle to a `File`, which owns and closes it.
    fn into_file(self) -> File {
        let handle = self.0;
        // Move out of the Drop type so the handle is closed only by the File.
        std::mem::forget(self);
        // SAFETY: `handle` is a live owned pipe handle and is not closed
        // anywhere else after this transfer.
        unsafe { File::from_raw_handle(handle as RawHandle) }
    }
}

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE {
            // SAFETY: the handle came from a Win32 create call and is owned here.
            unsafe { CloseHandle(self.0) };
        }
    }
}

// SAFETY: an owned kernel handle may be closed or waited on from any thread;
// the session methods only pass it to thread-safe Win32 calls.
unsafe impl Send for OwnedHandle {}
unsafe impl Sync for OwnedHandle {}

/// A pseudo-console closed once on drop while its pipe handles are still open.
struct OwnedHpc(HPCON);

impl OwnedHpc {
    fn take(&mut self) -> Option<HPCON> {
        (self.0 != 0).then(|| std::mem::replace(&mut self.0, 0))
    }
}

impl Drop for OwnedHpc {
    fn drop(&mut self) {
        if self.0 != 0 {
            // SAFETY: the pseudo-console was created here and not transferred.
            unsafe { ClosePseudoConsole(self.0) };
        }
    }
}

/// A process/thread attribute list deleted once on drop.
struct AttributeList {
    _storage: Vec<usize>,
    ptr: LPPROC_THREAD_ATTRIBUTE_LIST,
}

impl AttributeList {
    fn new(hpc: HPCON) -> io::Result<Self> {
        let mut size: usize = 0;
        // SAFETY: the sizing call is documented to fail with the required size
        // in `size`; no list is written.
        unsafe { InitializeProcThreadAttributeList(null_mut(), 1, 0, &mut size) };
        if size == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut storage = vec![0usize; size.div_ceil(std::mem::size_of::<usize>())];
        let ptr = storage.as_mut_ptr().cast::<c_void>();
        // SAFETY: `storage` is at least `size` bytes and stays alive in Self.
        if unsafe { InitializeProcThreadAttributeList(ptr, 1, 0, &mut size) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let list = Self {
            _storage: storage,
            ptr,
        };
        // SAFETY: `ptr` is an initialized attribute list; `hpc` is a live
        // pseudo-console handle and the value is copied at call time.
        if unsafe {
            UpdateProcThreadAttribute(
                list.ptr,
                0,
                PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE as usize,
                hpc as *const c_void,
                std::mem::size_of::<HPCON>(),
                null_mut(),
                null(),
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(list)
    }
}

impl Drop for AttributeList {
    fn drop(&mut self) {
        // SAFETY: the list was initialized above and is not used afterwards.
        unsafe { DeleteProcThreadAttributeList(self.ptr) };
    }
}

fn create_pipe() -> io::Result<(OwnedHandle, OwnedHandle)> {
    let mut read: HANDLE = null_mut();
    let mut write: HANDLE = null_mut();
    // SAFETY: both out-parameters are valid locals; null attributes mean the
    // handles are not inheritable (CreateProcess gets explicit ConPTY handles).
    if unsafe { CreatePipe(&mut read, &mut write, null::<SECURITY_ATTRIBUTES>(), 0) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let read = OwnedHandle::new(read)?;
    let write = OwnedHandle::new(write)?;
    Ok((read, write))
}

fn wide_nul(text: &std::ffi::OsStr) -> Vec<u16> {
    text.encode_wide().chain(std::iter::once(0)).collect()
}

/// Build a sorted, double-NUL-terminated UTF-16 environment block.
fn environment_block(env: &[(OsString, OsString)]) -> Vec<u16> {
    let mut entries: Vec<(String, Vec<u16>, Vec<u16>)> = Vec::new();
    for (name, value) in env {
        let name_wide: Vec<u16> = name.encode_wide().collect();
        let value_wide: Vec<u16> = value.encode_wide().collect();
        if name_wide.is_empty()
            || name_wide.contains(&0)
            || value_wide.contains(&0)
            || name_wide.contains(&u16::from(b'='))
        {
            continue;
        }
        let key = name.to_string_lossy().to_uppercase();
        if let Some(existing) = entries.iter_mut().find(|(k, _, _)| *k == key) {
            existing.2 = value_wide;
        } else {
            entries.push((key, name_wide, value_wide));
        }
    }
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    let mut block: Vec<u16> = Vec::new();
    for (_, name, value) in entries {
        block.extend(name);
        block.push(u16::from(b'='));
        block.extend(value);
        block.push(0);
    }
    block.push(0);
    block
}

/// One live pseudo-console session.
///
/// The host reads terminal bytes from `output` and writes input bytes to
/// `input`. Both are blocking pipe ends; callers on an async runtime use
/// dedicated blocking tasks for I/O and waiting.
pub struct ConPtySession {
    input: File,
    output: File,
    hpc: Mutex<Option<HPCON>>,
    process: OwnedHandle,
    job: OwnedHandle,
    pid: u32,
}

// SAFETY: every field is either a kernel handle / `File` (safe to use from any
// thread through thread-safe Win32 read/write/wait calls) or a `Mutex`-guarded
// `HPCON`. Methods never expose borrowed pointers and serialize console
// resize/close through the mutex.
unsafe impl Send for ConPtySession {}
unsafe impl Sync for ConPtySession {}

impl ConPtySession {
    /// Spawn `spec` attached to a new pseudo-console of the requested size.
    pub fn spawn(spec: &ConPtySpawn) -> io::Result<Arc<Self>> {
        let (input_read, input_write) = create_pipe()?;
        let (output_read, output_write) = create_pipe()?;
        let size = COORD {
            X: spec.cols.clamp(1, i16::MAX as u16) as i16,
            Y: spec.rows.clamp(1, i16::MAX as u16) as i16,
        };
        let mut hpc: HPCON = 0;
        // SAFETY: all four handles are live; `hpc` is a valid out-parameter.
        let hr =
            unsafe { CreatePseudoConsole(size, input_read.raw(), output_write.raw(), 0, &mut hpc) };
        if hr < 0 || hpc == 0 {
            return Err(io::Error::other(format!(
                "CreatePseudoConsole failed: 0x{:08x}",
                hr as u32
            )));
        }
        // The guard closes the pseudo-console on every early return.
        let mut hpc_guard = OwnedHpc(hpc);
        // CreatePseudoConsole duplicated the pipe ends into the console host;
        // our copies must be closed or the host pipe never reports EOF when the
        // console closes.
        drop(input_read);
        drop(output_write);
        let attributes = AttributeList::new(hpc)?;

        let job = OwnedHandle::new(
            // SAFETY: an unnamed job with default attributes.
            unsafe { CreateJobObjectW(null::<SECURITY_ATTRIBUTES>(), null()) },
        )?;
        let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        // SAFETY: `limits` is initialized and the length matches the class.
        if unsafe {
            SetInformationJobObject(
                job.raw(),
                JobObjectExtendedLimitInformation,
                &limits as *const _ as *const c_void,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }

        let mut command: Vec<OsString> = Vec::with_capacity(spec.args.len() + 1);
        command.push(OsString::from(&spec.program));
        command.extend(spec.args.iter().map(OsString::from));
        let mut line = crate::command_line(&command);
        let env_wide = environment_block(&spec.env);
        let cwd_wide = wide_nul(spec.cwd.as_os_str());

        let mut startup: STARTUPINFOEXW = unsafe { std::mem::zeroed() };
        startup.StartupInfo.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
        // Do not inherit the launcher's standard handles: without this the
        // console host never gets to hand the child its pseudo-console handles.
        startup.StartupInfo.dwFlags = windows_sys::Win32::System::Threading::STARTF_USESTDHANDLES;
        startup.StartupInfo.hStdInput = null_mut();
        startup.StartupInfo.hStdOutput = null_mut();
        startup.StartupInfo.hStdError = null_mut();
        startup.lpAttributeList = attributes.ptr;
        let mut info: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
        let flags = EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT | CREATE_SUSPENDED;
        // SAFETY: all pointers are valid for the duration of the call; the
        // child is created suspended so it cannot escape before job assignment.
        let created = unsafe {
            CreateProcessW(
                null(),
                line.as_mut_ptr(),
                null(),
                null(),
                0,
                flags,
                env_wide.as_ptr().cast::<c_void>(),
                cwd_wide.as_ptr(),
                &startup.StartupInfo,
                &mut info,
            )
        };
        let create_error = io::Error::last_os_error();
        drop(attributes);
        if created == 0 {
            return Err(create_error);
        }
        let process = match OwnedHandle::new(info.hProcess) {
            Ok(process) => process,
            Err(error) => {
                if !info.hProcess.is_null() {
                    // SAFETY: the process handle is live and owns the child.
                    unsafe { TerminateProcess(info.hProcess, 1) };
                }
                return Err(error);
            }
        };
        let thread = match OwnedHandle::new(info.hThread) {
            Ok(thread) => thread,
            Err(error) => {
                // SAFETY: the suspended child is owned by this call.
                unsafe {
                    TerminateProcess(process.raw(), 1);
                }
                return Err(error);
            }
        };
        // SAFETY: both handles are live; the child is suspended.
        if unsafe { AssignProcessToJobObject(job.raw(), process.raw()) } == 0 {
            let error = io::Error::last_os_error();
            // SAFETY: the suspended child is owned by this call.
            unsafe {
                TerminateProcess(process.raw(), 1);
            }
            return Err(error);
        }
        // SAFETY: the thread handle is live and the process is suspended.
        if unsafe { ResumeThread(thread.raw()) } == u32::MAX {
            let error = io::Error::last_os_error();
            // SAFETY: the job contains the child; terminating it closes the
            // failed launch.
            unsafe {
                TerminateJobObject(job.raw(), 1);
            }
            return Err(error);
        }
        drop(thread);

        let input = input_write.into_file();
        let output = output_read.into_file();
        let hpc = hpc_guard.take();
        Ok(Arc::new(Self {
            input,
            output,
            hpc: Mutex::new(hpc),
            process,
            job,
            pid: info.dwProcessId,
        }))
    }

    pub fn pid(&self) -> u32 {
        self.pid
    }

    /// Block until the direct child exits and return its exit code.
    pub fn wait(&self) -> io::Result<u32> {
        // SAFETY: the process handle is live.
        let waited = unsafe { WaitForSingleObject(self.process.raw(), INFINITE) };
        if waited != WAIT_OBJECT_0 {
            return Err(io::Error::last_os_error());
        }
        let mut code: u32 = 0;
        // SAFETY: `code` is a valid out-parameter for the live process handle.
        if unsafe { GetExitCodeProcess(self.process.raw(), &mut code) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(code)
    }

    /// Read terminal bytes produced by the console.
    pub fn read(&self, bytes: &mut [u8]) -> io::Result<usize> {
        let mut output = &self.output;
        output.read(bytes)
    }

    /// Write terminal input bytes to the console exactly once.
    pub fn write_input(&self, bytes: &[u8]) -> io::Result<()> {
        let mut input = &self.input;
        input.write_all(bytes)
    }

    pub fn resize(&self, cols: u16, rows: u16) -> io::Result<()> {
        let guard = self
            .hpc
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(hpc) = *guard else {
            return Err(io::Error::other("the pseudo-console is closed"));
        };
        let size = COORD {
            X: cols.clamp(1, i16::MAX as u16) as i16,
            Y: rows.clamp(1, i16::MAX as u16) as i16,
        };
        // SAFETY: `hpc` is a live pseudo-console; the mutex serializes close.
        let hr = unsafe { ResizePseudoConsole(hpc, size) };
        if hr < 0 {
            return Err(io::Error::other(format!(
                "ResizePseudoConsole failed: 0x{:08x}",
                hr as u32
            )));
        }
        Ok(())
    }

    /// Close the pseudo-console once. Idempotent; subsequent resizes fail.
    pub fn close_console(&self) {
        let hpc = self
            .hpc
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take();
        if let Some(hpc) = hpc {
            // SAFETY: the handle was created here and removed from the mutex.
            unsafe { ClosePseudoConsole(hpc) };
        }
    }

    /// Terminate every process in the job (the direct child and descendants).
    pub fn terminate_tree(&self) {
        // SAFETY: the job handle is live; terminating an empty job is benign.
        unsafe {
            TerminateJobObject(self.job.raw(), 1);
        }
    }

    /// Number of processes still alive in the job.
    pub fn active_processes(&self) -> io::Result<u32> {
        let mut accounting: JOBOBJECT_BASIC_ACCOUNTING_INFORMATION = unsafe { std::mem::zeroed() };
        let mut returned: u32 = 0;
        // SAFETY: `accounting` matches the requested class and length.
        if unsafe {
            QueryInformationJobObject(
                self.job.raw(),
                JobObjectBasicAccountingInformation,
                &mut accounting as *mut _ as *mut c_void,
                std::mem::size_of::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>() as u32,
                &mut returned,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(accounting.ActiveProcesses)
    }
}

impl Drop for ConPtySession {
    fn drop(&mut self) {
        self.terminate_tree();
        self.close_console();
    }
}
