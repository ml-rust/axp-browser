//! Windows `CreateProcessW` + `STARTUPINFOEXW` + `PROC_THREAD_ATTRIBUTE_HANDLE_LIST`
//! + `CREATE_NO_WINDOW` child spawning and Named Pipe handle adoption helpers.

#![allow(unsafe_code)]

use std::ffi::{OsStr, c_void};
use std::io;
use std::mem::{MaybeUninit, size_of};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle};
use std::path::PathBuf;
use std::ptr;
use std::slice;
use std::sync::atomic::{AtomicU64, Ordering};

use tokio::net::windows::named_pipe::ServerOptions;
use windows_sys::Win32::Foundation::{
    ERROR_ALREADY_EXISTS, GENERIC_READ, GENERIC_WRITE, HANDLE, HANDLE_FLAG_INHERIT,
    INVALID_HANDLE_VALUE, LocalFree, STILL_ACTIVE, SetHandleInformation, WAIT_OBJECT_0,
    WAIT_TIMEOUT,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows_sys::Win32::Security::Isolation::{
    CreateAppContainerProfile, DeriveAppContainerSidFromAppContainerName,
};
use windows_sys::Win32::Security::{
    FreeSid, GetTokenInformation, PSECURITY_DESCRIPTOR, PSID, SECURITY_ATTRIBUTES,
    SECURITY_CAPABILITIES, TOKEN_QUERY, TOKEN_USER, TokenUser,
};
use windows_sys::Win32::Storage::FileSystem::{CreateFileW, FILE_FLAG_OVERLAPPED, OPEN_EXISTING};
use windows_sys::Win32::System::Threading::{
    CREATE_NO_WINDOW as WIN32_CREATE_NO_WINDOW, CREATE_SUSPENDED, CreateProcessW,
    DeleteProcThreadAttributeList, EXTENDED_STARTUPINFO_PRESENT, GetCurrentProcess,
    GetExitCodeProcess, InitializeProcThreadAttributeList, LPPROC_THREAD_ATTRIBUTE_LIST,
    OpenProcessToken, PROC_THREAD_ATTRIBUTE_HANDLE_LIST,
    PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES, PROCESS_INFORMATION, ResumeThread, STARTUPINFOEXW,
    TerminateProcess, UpdateProcThreadAttribute, WaitForSingleObject,
};

use crate::ipc_stream::{IpcStream, connect_accepted_server};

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

/// Owned AppContainer security capabilities attached to a child process via
/// `PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES`.
///
/// Created via [`create_appcontainer_capabilities`] and automatically freed with
/// `FreeSid` on [`Drop`].
#[derive(Debug)]
pub struct WindowsAppContainerCapabilities {
    app_container_sid: PSID,
}

impl WindowsAppContainerCapabilities {
    /// Return the underlying Win32 AppContainer `PSID` pointer.
    #[must_use]
    pub fn app_container_sid(&self) -> *mut c_void {
        self.app_container_sid
    }
}

impl Drop for WindowsAppContainerCapabilities {
    fn drop(&mut self) {
        if !self.app_container_sid.is_null() {
            // SAFETY: `self.app_container_sid` was allocated by `CreateAppContainerProfile`
            // or `DeriveAppContainerSidFromAppContainerName` and is freed once here.
            unsafe {
                let _ = FreeSid(self.app_container_sid);
            }
        }
    }
}

// SAFETY: `app_container_sid` is an immutable OS-allocated SID freed only on `Drop`.
unsafe impl Send for WindowsAppContainerCapabilities {}
// SAFETY: Concurrent read-only access to the OS-allocated SID is safe.
unsafe impl Sync for WindowsAppContainerCapabilities {}

/// Create or open a zero-capability Windows AppContainer profile and return its owned SID.
///
/// Calls `CreateAppContainerProfile`, falling back to `DeriveAppContainerSidFromAppContainerName`
/// when the profile already exists (`HRESULT_FROM_WIN32(ERROR_ALREADY_EXISTS)`).
pub fn create_appcontainer_capabilities(
    profile_name: &str,
) -> io::Result<WindowsAppContainerCapabilities> {
    if profile_name.is_empty() || profile_name.contains('\0') {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "AppContainer profile name must be non-empty and contain no NUL characters",
        ));
    }
    const HRESULT_ALREADY_EXISTS: i32 = (0x8007_0000u32 | ERROR_ALREADY_EXISTS) as i32;

    let wide_name = encode_wide_nul(OsStr::new(profile_name));
    let wide_desc = encode_wide_nul(OsStr::new("AXP Browser sandboxed renderer AppContainer"));
    let mut sid: PSID = ptr::null_mut();

    // SAFETY: `wide_name` and `wide_desc` are NUL-terminated UTF-16 strings; `sid` receives
    // an OS-allocated `PSID` freed via `FreeSid` in `WindowsAppContainerCapabilities::drop`.
    let hr = unsafe {
        CreateAppContainerProfile(
            wide_name.as_ptr(),
            wide_name.as_ptr(),
            wide_desc.as_ptr(),
            ptr::null(),
            0,
            &raw mut sid,
        )
    };
    if hr == HRESULT_ALREADY_EXISTS {
        // SAFETY: `wide_name` is NUL-terminated UTF-16 and `sid` receives an OS-allocated `PSID`.
        let derive_hr =
            unsafe { DeriveAppContainerSidFromAppContainerName(wide_name.as_ptr(), &raw mut sid) };
        if derive_hr < 0 || sid.is_null() {
            return Err(io::Error::from_raw_os_error(derive_hr));
        }
    } else if hr < 0 || sid.is_null() {
        return Err(io::Error::from_raw_os_error(hr));
    }

    Ok(WindowsAppContainerCapabilities {
        app_container_sid: sid,
    })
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
/// The server end is hardened with `PIPE_REJECT_REMOTE_CLIENTS` and an explicit
/// protected DACL granting access only to the current user SID, and returned as an
/// async [`IpcStream`]. The client end is opened with `FILE_FLAG_OVERLAPPED` and
/// `bInheritHandle = TRUE` so it can be passed explicitly in
/// [`WindowsSpawnConfig::inherited_handles`].
pub fn create_inheritable_named_pipe_pair() -> io::Result<(IpcStream, OwnedHandle)> {
    let seq = CHILD_PIPE_SEQ.fetch_add(1, Ordering::Relaxed);
    let pipe_name = format!(r"\\.\pipe\axp-browser-child-{}-{seq}", std::process::id());
    let sd = build_current_user_security_descriptor()?;
    let mut server_sa = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: sd.as_ptr(),
        bInheritHandle: 0,
    };
    // SAFETY: `server_sa` is a valid `SECURITY_ATTRIBUTES` struct whose
    // `lpSecurityDescriptor` stays live for the duration of `CreateNamedPipeW`.
    let server = unsafe {
        ServerOptions::new()
            .first_pipe_instance(true)
            .reject_remote_clients(true)
            .create_with_security_attributes_raw(&pipe_name, (&raw mut server_sa).cast())?
    };

    let wide_name = encode_wide_nul(OsStr::new(&pipe_name));
    let client_sa = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: sd.as_ptr(),
        bInheritHandle: 1,
    };

    // SAFETY: `wide_name` is NUL-terminated UTF-16 and `client_sa` is valid for the call.
    let raw_client = unsafe {
        CreateFileW(
            wide_name.as_ptr(),
            GENERIC_READ | GENERIC_WRITE,
            0,
            &raw const client_sa,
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
    connect_accepted_server(&server)?;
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
    spawn_windows_child_with_capabilities(config, None)
}

/// Spawn a Windows child process with an explicit handle allowlist and optional
/// AppContainer `PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES`.
pub fn spawn_windows_child_with_capabilities(
    config: &WindowsSpawnConfig,
    app_container: Option<&WindowsAppContainerCapabilities>,
) -> io::Result<WindowsChildProcess> {
    let mut handle_list = prepare_inheritable_handles(&config.inherited_handles)?;
    let mut sec_caps = match app_container {
        Some(caps) => {
            if caps.app_container_sid.is_null() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "app_container_sid must be non-null",
                ));
            }
            Some(SECURITY_CAPABILITIES {
                AppContainerSid: caps.app_container_sid,
                Capabilities: ptr::null_mut(),
                CapabilityCount: 0,
                Reserved: 0,
            })
        }
        None => None,
    };
    let (attr_buf, attr_list_ptr) = init_proc_thread_attrs(&mut handle_list, sec_caps.as_mut())?;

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

    // SAFETY: All wide strings, `startup`, `handle_list`, `sec_caps`, `attr_buf`,
    // and `proc_info` remain valid for the duration of `CreateProcessW`.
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
        // SAFETY: `attr_list_ptr` was initialized in `init_proc_thread_attrs` and is deleted once.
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

fn init_proc_thread_attrs(
    handle_list: &mut [HANDLE],
    sec_caps: Option<&mut SECURITY_CAPABILITIES>,
) -> io::Result<(Vec<u64>, LPPROC_THREAD_ATTRIBUTE_LIST)> {
    let attr_count = u32::from(!handle_list.is_empty()) + u32::from(sec_caps.is_some());
    if attr_count == 0 {
        return Ok((Vec::new(), ptr::null_mut()));
    }
    let mut attr_size: usize = 0;
    // SAFETY: Querying required byte size for `InitializeProcThreadAttributeList`.
    unsafe {
        let _ =
            InitializeProcThreadAttributeList(ptr::null_mut(), attr_count, 0, &raw mut attr_size);
    }
    let mut attr_buf: Vec<u64> = vec![0u64; attr_size.div_ceil(size_of::<u64>())];
    let ptr: LPPROC_THREAD_ATTRIBUTE_LIST = attr_buf.as_mut_ptr().cast();
    // SAFETY: `attr_buf` is 8-byte aligned and at least `attr_size` bytes long.
    let init_ok =
        unsafe { InitializeProcThreadAttributeList(ptr, attr_count, 0, &raw mut attr_size) };
    if init_ok == 0 {
        return Err(io::Error::last_os_error());
    }
    if !handle_list.is_empty() {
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
    }
    if let Some(caps) = sec_caps {
        // SAFETY: `ptr` was initialized above; caller keeps `caps` alive across `CreateProcessW`.
        let upd_ok = unsafe {
            UpdateProcThreadAttribute(
                ptr,
                0,
                PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES as usize,
                (caps as *mut SECURITY_CAPABILITIES).cast(),
                size_of::<SECURITY_CAPABILITIES>(),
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
    }
    Ok((attr_buf, ptr))
}

struct LocalSecurityDescriptor(PSECURITY_DESCRIPTOR);

impl LocalSecurityDescriptor {
    fn as_ptr(&self) -> PSECURITY_DESCRIPTOR {
        self.0
    }
}

impl Drop for LocalSecurityDescriptor {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `self.0` was allocated by `ConvertStringSecurityDescriptorToSecurityDescriptorW`.
            unsafe {
                let _ = LocalFree(self.0);
            }
        }
    }
}

fn build_current_user_pipe_sddl(user_sid: &str) -> String {
    format!("D:P(A;;GA;;;{user_sid})")
}

fn query_current_user_sid_string() -> io::Result<String> {
    let mut raw_token: HANDLE = ptr::null_mut();
    // SAFETY: `GetCurrentProcess()` returns a valid pseudo-handle; `raw_token` is writable.
    let opened = unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &raw mut raw_token) };
    if opened == 0 || raw_token.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `raw_token` is a valid non-null handle uniquely owned here.
    let token = unsafe { OwnedHandle::from_raw_handle(raw_token as RawHandle) };

    let mut needed: u32 = 0;
    // SAFETY: First call queries required buffer size for `TokenUser` on current process token.
    unsafe {
        let _ = GetTokenInformation(
            token.as_raw_handle() as HANDLE,
            TokenUser,
            ptr::null_mut(),
            0,
            &raw mut needed,
        );
    }
    if needed == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut buf: Vec<u64> = vec![0u64; (needed as usize).div_ceil(size_of::<u64>())];
    // SAFETY: `buf` is 8-byte aligned and holds at least `needed` bytes for `TOKEN_USER`.
    let ok = unsafe {
        GetTokenInformation(
            token.as_raw_handle() as HANDLE,
            TokenUser,
            buf.as_mut_ptr().cast(),
            needed,
            &raw mut needed,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `GetTokenInformation(TokenUser)` succeeded and initialized `TOKEN_USER` at `buf`.
    let token_user = unsafe { &*(buf.as_ptr().cast::<TOKEN_USER>()) };
    let mut wide_sid: *mut u16 = ptr::null_mut();
    // SAFETY: `token_user.User.Sid` is a valid SID pointer inside `buf`.
    let conv_ok = unsafe { ConvertSidToStringSidW(token_user.User.Sid, &raw mut wide_sid) };
    if conv_ok == 0 || wide_sid.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `wide_sid` is a NUL-terminated UTF-16 string allocated by `ConvertSidToStringSidW`.
    let sid_string = unsafe {
        let mut len = 0usize;
        while *wide_sid.add(len) != 0 {
            len += 1;
        }
        let s = String::from_utf16_lossy(slice::from_raw_parts(wide_sid, len));
        let _ = LocalFree(wide_sid.cast());
        s
    };
    Ok(sid_string)
}

fn build_current_user_security_descriptor() -> io::Result<LocalSecurityDescriptor> {
    let sid = query_current_user_sid_string()?;
    let sddl = build_current_user_pipe_sddl(&sid);
    let sddl_wide = encode_wide_nul(OsStr::new(&sddl));
    let mut sd: PSECURITY_DESCRIPTOR = ptr::null_mut();
    // SAFETY: `sddl_wide` is NUL-terminated UTF-16 and `sd` receives a `LocalAlloc` descriptor.
    let ok = unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl_wide.as_ptr(),
            SDDL_REVISION_1,
            &raw mut sd,
            ptr::null_mut(),
        )
    };
    if ok == 0 || sd.is_null() {
        return Err(io::Error::last_os_error());
    }
    Ok(LocalSecurityDescriptor(sd))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn current_user_pipe_sddl_uses_protected_owner_only_dacl() {
        let sddl = build_current_user_pipe_sddl("S-1-5-21-100-200-300-1001");
        assert_eq!(sddl, "D:P(A;;GA;;;S-1-5-21-100-200-300-1001)");
    }
}
