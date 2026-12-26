//! Windows Job Object and AppContainer enforcement for renderer processes.

#![allow(unsafe_code)]

use std::io;
use std::mem::{MaybeUninit, size_of};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle};
use std::ptr;
use std::sync::Mutex;

use sandboxr::windows::WindowsSandboxConfig;
use sandboxr::{SandboxReport, SandboxStatus};
use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::Security::{GetTokenInformation, TOKEN_QUERY, TokenIsAppContainer};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JobObjectExtendedLimitInformation, SetInformationJobObject,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

use crate::error::SandboxError;

static SELF_JOB_GUARD: Mutex<Option<WindowsJobGuard>> = Mutex::new(None);

/// Owned handle to a Windows Job Object enforcing renderer memory and process caps.
///
/// Dropping this guard closes the Job Object handle; when
/// `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` is active, closing the last handle terminates
/// all assigned child processes.
#[derive(Debug)]
pub struct WindowsJobGuard {
    job: OwnedHandle,
}

impl WindowsJobGuard {
    /// Return the underlying raw Win32 Job Object handle.
    #[must_use]
    pub fn as_raw_handle(&self) -> RawHandle {
        self.job.as_raw_handle()
    }
}

/// Create a Windows Job Object configured from `config` and assign `process_handle` to it.
///
/// Intended for host-side assignment immediately after spawning a suspended renderer
/// child via `CreateProcessW` and before resuming its primary thread.
pub fn apply_windows_job_object_to_process(
    process_handle: RawHandle,
    config: &WindowsSandboxConfig,
) -> Result<WindowsJobGuard, SandboxError> {
    validate_windows_config(config)?;
    let job = create_configured_job(config)?;
    // SAFETY: `job` is a valid Job Object handle and `process_handle` is a valid process handle.
    let assigned = unsafe {
        AssignProcessToJobObject(job.as_raw_handle() as HANDLE, process_handle as HANDLE)
    };
    if assigned == 0 {
        return Err(SandboxError::Seccomp(format!(
            "AssignProcessToJobObject failed: {}",
            io::Error::last_os_error()
        )));
    }
    Ok(WindowsJobGuard { job })
}

/// Enforce fail-closed Windows Job Object limits on the current renderer process
/// and report AppContainer token status.
///
/// Never reports [`SandboxStatus::Enforced`] when the process is not running inside
/// an AppContainer token: returns [`SandboxStatus::Degraded`] when `allow_degraded`
/// is `true`, and fails closed with [`SandboxError::Seccomp`] when `false`.
pub(crate) fn apply_windows_self_sandbox(
    config: &WindowsSandboxConfig,
    allow_degraded: bool,
) -> Result<SandboxReport, SandboxError> {
    validate_windows_config(config)?;
    let job = create_configured_job(config)?;
    // SAFETY: `job` is a valid Job Object handle and `GetCurrentProcess()` returns a valid
    // pseudo-handle for the current process.
    let assigned =
        unsafe { AssignProcessToJobObject(job.as_raw_handle() as HANDLE, GetCurrentProcess()) };
    if assigned == 0 {
        return Err(SandboxError::Seccomp(format!(
            "AssignProcessToJobObject(self) failed: {}",
            io::Error::last_os_error()
        )));
    }

    // Keep the Job Object handle alive for the lifetime of this process.
    if let Ok(mut slot) = SELF_JOB_GUARD.lock() {
        *slot = Some(WindowsJobGuard { job });
    } else {
        std::mem::forget(job);
    }

    let appcontainer_enforced = query_current_process_is_appcontainer();
    let status = classify_windows_sandbox_status(appcontainer_enforced, allow_degraded)?;
    Ok(SandboxReport {
        os: std::env::consts::OS,
        backend: "windows-appcontainer",
        landlock_abi: None,
        seccomp_enforced: false,
        namespaces_enforced: false,
        seatbelt_enforced: false,
        appcontainer_enforced,
        status,
    })
}

fn classify_windows_sandbox_status(
    appcontainer_enforced: bool,
    allow_degraded: bool,
) -> Result<SandboxStatus, SandboxError> {
    if appcontainer_enforced {
        return Ok(SandboxStatus::Enforced);
    }
    if allow_degraded {
        return Ok(SandboxStatus::Degraded(
            "Windows renderer is not running inside an AppContainer token".to_owned(),
        ));
    }
    Err(SandboxError::Seccomp(
        "Windows renderer sandbox requires AppContainer isolation and degraded mode is disabled"
            .to_owned(),
    ))
}

/// Probe Windows sandbox capabilities without mutating the current process.
#[must_use]
pub(crate) fn probe_windows_sandbox() -> SandboxReport {
    let appcontainer_enforced = query_current_process_is_appcontainer();
    SandboxReport {
        os: std::env::consts::OS,
        backend: "windows-appcontainer",
        landlock_abi: None,
        seccomp_enforced: false,
        namespaces_enforced: false,
        seatbelt_enforced: false,
        appcontainer_enforced,
        status: SandboxStatus::Degraded("not applied yet (probe only)".to_owned()),
    }
}

fn validate_windows_config(config: &WindowsSandboxConfig) -> Result<(), SandboxError> {
    if !config.use_app_container || !config.restricted_token {
        return Err(SandboxError::InvalidLimit(
            "Windows renderer sandbox requires AppContainer and restricted token",
        ));
    }
    if config.allow_network_capability || config.allow_subprocesses {
        return Err(SandboxError::InvalidLimit(
            "Windows renderer sandbox must disable network capability and subprocesses",
        ));
    }
    Ok(())
}

fn create_configured_job(config: &WindowsSandboxConfig) -> Result<OwnedHandle, SandboxError> {
    // SAFETY: Creating an anonymous Job Object with default security attributes.
    let raw_job = unsafe { CreateJobObjectW(ptr::null(), ptr::null()) };
    if raw_job.is_null() {
        return Err(SandboxError::Seccomp(format!(
            "CreateJobObjectW failed: {}",
            io::Error::last_os_error()
        )));
    }
    // SAFETY: `raw_job` is a valid non-null handle uniquely owned here.
    let job = unsafe { OwnedHandle::from_raw_handle(raw_job as RawHandle) };

    // SAFETY: `JOBOBJECT_EXTENDED_LIMIT_INFORMATION` is a plain C struct.
    let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION =
        unsafe { MaybeUninit::zeroed().assume_init() };
    info.BasicLimitInformation.LimitFlags = config.job_object_limit_flags;
    if let Some(limit) = config.active_process_limit {
        info.BasicLimitInformation.ActiveProcessLimit = limit;
    }
    if let Some(mem_bytes) = config.memory_limit_bytes {
        let clamped = usize::try_from(mem_bytes).unwrap_or(usize::MAX);
        info.ProcessMemoryLimit = clamped;
        info.JobMemoryLimit = clamped;
    }

    // SAFETY: `job` is live and `info` has exact size `size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>()`.
    let ok = unsafe {
        SetInformationJobObject(
            job.as_raw_handle() as HANDLE,
            JobObjectExtendedLimitInformation,
            (&raw const info).cast(),
            size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        )
    };
    if ok == 0 {
        return Err(SandboxError::Seccomp(format!(
            "SetInformationJobObject failed: {}",
            io::Error::last_os_error()
        )));
    }
    Ok(job)
}

fn query_current_process_is_appcontainer() -> bool {
    let mut raw_token: HANDLE = ptr::null_mut();
    // SAFETY: `GetCurrentProcess()` returns a valid pseudo-handle; `raw_token` is writable.
    let opened = unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &raw mut raw_token) };
    if opened == 0 || raw_token.is_null() {
        return false;
    }
    // SAFETY: `raw_token` is a valid non-null handle uniquely owned here.
    let token = unsafe { OwnedHandle::from_raw_handle(raw_token as RawHandle) };

    let mut is_appcontainer: u32 = 0;
    let mut return_len: u32 = 0;
    // SAFETY: `token` is a valid process token handle; `is_appcontainer` and `return_len`
    // point to writable stack `u32` storage.
    let ok = unsafe {
        GetTokenInformation(
            token.as_raw_handle() as HANDLE,
            TokenIsAppContainer,
            (&raw mut is_appcontainer).cast(),
            size_of::<u32>() as u32,
            &raw mut return_len,
        )
    };
    ok != 0 && is_appcontainer != 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn non_appcontainer_fails_closed_unless_degraded_allowed() {
        assert_eq!(
            classify_windows_sandbox_status(true, false),
            Ok(SandboxStatus::Enforced)
        );
        assert!(classify_windows_sandbox_status(false, false).is_err());
        assert!(matches!(
            classify_windows_sandbox_status(false, true),
            Ok(SandboxStatus::Degraded(_))
        ));
    }
}
