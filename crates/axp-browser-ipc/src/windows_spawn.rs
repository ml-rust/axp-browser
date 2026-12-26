//! Windows `CreateProcessW` + `STARTUPINFOEXW` + `PROC_THREAD_ATTRIBUTE_HANDLE_LIST`
//! + `CREATE_NO_WINDOW` child spawning and Named Pipe handle adoption helpers.

#![allow(unsafe_code)]

use std::ffi::OsStr;
use std::io;
use std::mem::{MaybeUninit, size_of};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle};
use std::path::PathBuf;
use std::ptr;
use std::sync::atomic::{AtomicU64, Ordering};

use tokio::net::windows::named_pipe::ServerOptions;
use windows_sys::Win32::Foundation::{
    GENERIC_READ, GENERIC_WRITE, HANDLE, HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE, STILL_ACTIVE,
    SetHandleInformation, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
use windows_sys::Win32::Storage::FileSystem::{CreateFileW, FILE_FLAG_OVERLAPPED, OPEN_EXISTING};
use windows_sys::Win32::System::Threading::{
    CREATE_NO_WINDOW as WIN32_CREATE_NO_WINDOW, CREATE_SUSPENDED, CreateProcessW,
    DeleteProcThreadAttributeList, EXTENDED_STARTUPINFO_PRESENT, GetExitCodeProcess,
    InitializeProcThreadAttributeList, LPPROC_THREAD_ATTRIBUTE_LIST,
    PROC_THREAD_ATTRIBUTE_HANDLE_LIST, PROCESS_INFORMATION, ResumeThread, STARTUPINFOEXW,
    TerminateProcess, UpdateProcThreadAttribute, WaitForSingleObject,
};

use crate::ipc_stream::IpcStream;

/// Win32 creation flag preventing a console window from flashing when spawning child processes.
pub const CREATE_NO_WINDOW: u32 = WIN32_CREATE_NO_WINDOW;

static CHILD_PIPE_SEQ: AtomicU64 = AtomicU64::new(1);

/// Configuration for spawning a Windows child process with an explicit handle allowlist.
#[derive(Debug, Clone)]
pub struct WindowsSpawnConfig {
    /// Executable path passed as `lpApplicationName` and argv[0].
    pub binary: PathBuf,
    /// Command-line arguments appended after `binary`.
    pub args: Vec<String>,
    /// Explicit handles inherited by the child via `PROC_THREAD_ATTRIBUTE_HANDLE_LIST`.
    pub inherited_handles: Vec<RawHandle>,
    /// Start the primary thread suspended so the caller can attach a Job Object before resume.
    pub start_suspended: bool,
}

/// Owned Windows child process spawned via [`spawn_windows_child`].
#[derive(Debug)]
pub struct WindowsChildProcess {
    process: OwnedHandle,
    primary_thread: Option<OwnedHandle>,
    pid: u32,
}

impl WindowsChildProcess {
    /// Return the OS process ID of the spawned child.
    #[must_use]
    pub fn pid(&self) -> u32 {
        self.pid
    }

    /// Return the raw Win32 process handle (for example, to attach a Job Object).
    #[must_use]
    pub fn process_handle(&self) -> RawHandle {
        self.process.as_raw_handle()
    }

    /// Resume the primary thread when spawned with `start_suspended = true`.
    pub fn resume(&mut self) -> io::Result<()> {
        let Some(thread) = self.primary_thread.take() else {
            return Ok(());
        };
        // SAFETY: `thread` is a valid primary thread handle from `CreateProcessW`.
        let prev = unsafe { ResumeThread(thread.as_raw_handle() as HANDLE) };
        if prev == u32::MAX {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    /// Check whether the child has exited without blocking, returning its exit code if exited.
    pub fn try_wait(&self) -> io::Result<Option<u32>> {
        // SAFETY: `self.process` is a valid process handle.
        let wait = unsafe { WaitForSingleObject(self.process.as_raw_handle() as HANDLE, 0) };
        if wait == WAIT_TIMEOUT {
            return Ok(None);
        }
        if wait != WAIT_OBJECT_0 {
            return Err(io::Error::last_os_error());
        }
        self.exit_code().map(Some)
    }

    /// Block until the child exits and return its exit code.
    pub fn wait(&self) -> io::Result<u32> {
        // SAFETY: `self.process` is a valid process handle.
        let wait = unsafe { WaitForSingleObject(self.process.as_raw_handle() as HANDLE, u32::MAX) };
        if wait != WAIT_OBJECT_0 {
            return Err(io::Error::last_os_error());
        }
        self.exit_code()
    }

    /// Terminate the child process immediately.
    pub fn kill(&self) -> io::Result<()> {
        // SAFETY: `self.process` is a valid process handle.
        let ok = unsafe { TerminateProcess(self.process.as_raw_handle() as HANDLE, 1) };
        if ok == 0 {
            let err = io::Error::last_os_error();
            if self.try_wait()?.is_some() {
                return Ok(());
            }
            return Err(err);
        }
        Ok(())
    }

    fn exit_code(&self) -> io::Result<u32> {
        let mut code: u32 = 0;
        // SAFETY: `self.process` is valid and `code` is writable stack storage.
        let ok =
            unsafe { GetExitCodeProcess(self.process.as_raw_handle() as HANDLE, &raw mut code) };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        if code == STILL_ACTIVE as u32 {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "child process is still active",
            ));
        }
        Ok(code)
    }
}

/// Create a connected `(parent_stream, inheritable_child_pipe_handle)` Named Pipe pair.
///
/// The server end is returned as an async [`IpcStream`]. The client end is opened with
/// `FILE_FLAG_OVERLAPPED` and `bInheritHandle = TRUE` so it can be passed explicitly in
/// [`WindowsSpawnConfig::inherited_handles`].
pub fn create_inheritable_named_pipe_pair() -> io::Result<(IpcStream, OwnedHandle)> {
    let seq = CHILD_PIPE_SEQ.fetch_add(1, Ordering::Relaxed);
    let pipe_name = format!(r"\\.\pipe\axp-browser-child-{}-{seq}", std::process::id());
    let server = ServerOptions::new()
        .first_pipe_instance(true)
        .reject_remote_clients(true)
        .create(&pipe_name)?;

    let wide_name = encode_wide_nul(OsStr::new(&pipe_name));
    let sa = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: ptr::null_mut(),
        bInheritHandle: 1,
    };

    // SAFETY: `wide_name` is NUL-terminated UTF-16 and `sa` is valid for the duration of the call.
    let raw_client = unsafe {
        CreateFileW(
            wide_name.as_ptr(),
            GENERIC_READ | GENERIC_WRITE,
            0,
            &raw const sa,
            OPEN_EXISTING,
            FILE_FLAG_OVERLAPPED,
            ptr::null_mut(),
        )
    };
    if raw_client == INVALID_HANDLE_VALUE || raw_client.is_null() {
        return Err(io::Error::last_os_error());
    }

    // SAFETY: `raw_client` is a newly opened valid handle uniquely owned here.
    let client_handle = unsafe { OwnedHandle::from_raw_handle(raw_client as RawHandle) };
    Ok((IpcStream::from_named_pipe_server(server), client_handle))
}

/// Validate and adopt an inherited overlapped Named Pipe handle inside a Windows child process.
///
/// Clears `HANDLE_FLAG_INHERIT` so grandchild processes cannot inherit the pipe handle.
pub fn adopt_inherited_pipe_handle(raw_handle: usize) -> io::Result<IpcStream> {
    if raw_handle == 0 || raw_handle as HANDLE == INVALID_HANDLE_VALUE {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("invalid inherited Windows pipe handle: {raw_handle}"),
        ));
    }
    let handle = raw_handle as HANDLE;
    // SAFETY: Clearing `HANDLE_FLAG_INHERIT` on the inherited handle prevents further leakage.
    let ok = unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0) };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    IpcStream::from_raw_pipe_handle(raw_handle as RawHandle)
}

/// Spawn a Windows child process using `CreateProcessW`, `STARTUPINFOEXW`,
/// `PROC_THREAD_ATTRIBUTE_HANDLE_LIST`, and `CREATE_NO_WINDOW`.
pub fn spawn_windows_child(config: &WindowsSpawnConfig) -> io::Result<WindowsChildProcess> {
    let mut handle_list = prepare_inheritable_handles(&config.inherited_handles)?;
    let (mut attr_buf, attr_list_ptr) = init_handle_list_attr(&mut handle_list)?;

    // SAFETY: `STARTUPINFOEXW` is a plain C struct; zero-initialization is valid.
    let mut startup: STARTUPINFOEXW = unsafe { MaybeUninit::zeroed().assume_init() };
    startup.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
    startup.lpAttributeList = attr_list_ptr;

    let app_wide = encode_wide_nul(config.binary.as_os_str());
    let mut cmdline_wide = build_command_line(&config.binary, &config.args);
    let mut flags = CREATE_NO_WINDOW | EXTENDED_STARTUPINFO_PRESENT;
    if config.start_suspended {
        flags |= CREATE_SUSPENDED;
    }

    // SAFETY: `PROCESS_INFORMATION` is a plain C struct; zero-initialization is valid.
    let mut proc_info: PROCESS_INFORMATION = unsafe { MaybeUninit::zeroed().assume_init() };
    let inherit_handles: i32 = i32::from(!handle_list.is_empty());

    // SAFETY: All wide strings, `startup`, `handle_list`, `attr_buf`, and `proc_info`
    // remain valid for the duration of `CreateProcessW`.
    let created = unsafe {
        CreateProcessW(
            app_wide.as_ptr(),
            cmdline_wide.as_mut_ptr(),
            ptr::null(),
            ptr::null(),
            inherit_handles,
            flags,
            ptr::null(),
            ptr::null(),
            &raw mut startup.StartupInfo,
            &raw mut proc_info,
        )
    };

    if !attr_list_ptr.is_null() {
        // SAFETY: `attr_list_ptr` was initialized in `init_handle_list_attr` and is deleted once.
        unsafe { DeleteProcThreadAttributeList(attr_list_ptr) };
    }
    drop(attr_buf);

    if created == 0 {
        return Err(io::Error::last_os_error());
    }

    // SAFETY: `proc_info.hProcess` and `proc_info.hThread` are valid handles returned by `CreateProcessW`.
    let process = unsafe { OwnedHandle::from_raw_handle(proc_info.hProcess as RawHandle) };
    // SAFETY: `proc_info.hThread` is valid and uniquely owned here.
    let thread = unsafe { OwnedHandle::from_raw_handle(proc_info.hThread as RawHandle) };

    Ok(WindowsChildProcess {
        process,
        primary_thread: if config.start_suspended {
            Some(thread)
        } else {
            drop(thread);
            None
        },
        pid: proc_info.dwProcessId,
    })
}

fn prepare_inheritable_handles(raw_handles: &[RawHandle]) -> io::Result<Vec<HANDLE>> {
    let mut handle_list = Vec::with_capacity(raw_handles.len());
    for &raw in raw_handles {
        let handle = raw as HANDLE;
        if handle.is_null() || handle == INVALID_HANDLE_VALUE {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "inherited_handles contains null or INVALID_HANDLE_VALUE",
            ));
        }
        // SAFETY: Marking each allowlisted handle inheritable before `CreateProcessW`.
        let ok = unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT) };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        handle_list.push(handle);
    }
    Ok(handle_list)
}

fn init_handle_list_attr(
    handle_list: &mut [HANDLE],
) -> io::Result<(Vec<u64>, LPPROC_THREAD_ATTRIBUTE_LIST)> {
    if handle_list.is_empty() {
        return Ok((Vec::new(), ptr::null_mut()));
    }
    let mut attr_size: usize = 0;
    // SAFETY: Querying required byte size for `InitializeProcThreadAttributeList`.
    unsafe {
        let _ = InitializeProcThreadAttributeList(ptr::null_mut(), 1, 0, &raw mut attr_size);
    }
    let mut attr_buf: Vec<u64> = vec![0u64; attr_size.div_ceil(size_of::<u64>())];
    let ptr: LPPROC_THREAD_ATTRIBUTE_LIST = attr_buf.as_mut_ptr().cast();
    // SAFETY: `attr_buf` is 8-byte aligned and at least `attr_size` bytes long.
    let init_ok = unsafe { InitializeProcThreadAttributeList(ptr, 1, 0, &raw mut attr_size) };
    if init_ok == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `ptr` was initialized above; caller keeps `handle_list` alive across `CreateProcessW`.
    let upd_ok = unsafe {
        UpdateProcThreadAttribute(
            ptr,
            0,
            PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize,
            handle_list.as_mut_ptr().cast(),
            handle_list.len() * size_of::<HANDLE>(),
            ptr::null_mut(),
            ptr::null_mut(),
        )
    };
    if upd_ok == 0 {
        let err = io::Error::last_os_error();
        // SAFETY: `ptr` was initialized by `InitializeProcThreadAttributeList`.
        unsafe { DeleteProcThreadAttributeList(ptr) };
        return Err(err);
    }
    Ok((attr_buf, ptr))
}

fn encode_wide_nul(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(std::iter::once(0)).collect()
}

fn build_command_line(binary: &PathBuf, args: &[String]) -> Vec<u16> {
    let mut cmd = String::new();
    push_quoted_arg(&mut cmd, &binary.to_string_lossy());
    for arg in args {
        cmd.push(' ');
        push_quoted_arg(&mut cmd, arg);
    }
    cmd.encode_utf16().chain(std::iter::once(0)).collect()
}

fn push_quoted_arg(out: &mut String, arg: &str) {
    let needs_quotes = arg.is_empty() || arg.chars().any(|c| matches!(c, ' ' | '\t' | '"'));
    if !needs_quotes {
        out.push_str(arg);
        return;
    }
    out.push('"');
    let mut backslashes = 0usize;
    for ch in arg.chars() {
        if ch == '\\' {
            backslashes += 1;
        } else if ch == '"' {
            for _ in 0..(backslashes * 2 + 1) {
                out.push('\\');
            }
            out.push('"');
            backslashes = 0;
        } else {
            for _ in 0..backslashes {
                out.push('\\');
            }
            backslashes = 0;
            out.push(ch);
        }
    }
    for _ in 0..(backslashes * 2) {
        out.push('\\');
    }
    out.push('"');
}
