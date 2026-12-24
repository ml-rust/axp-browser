//! Ordered application of the Linux renderer sandbox stages.

use crate::backend::SandboxBackendKind;
use crate::error::SandboxError;
use crate::landlock::LandlockStatus;
use crate::profile::{KERNEL_SETUP_ORDER, SandboxProfile, SandboxStage};

/// Bound glibc's per-thread malloc arena count before spawning worker threads.
///
/// Multi-threaded Tokio and background JIT workers otherwise allocate up to
/// `8 * cores` independent 64 MiB arenas that retain freed memory across pages.
/// Respects an explicit `MALLOC_ARENA_MAX` environment override when set.
pub fn configure_process_allocator() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    {
        if std::env::var_os("MALLOC_ARENA_MAX").is_none() {
            #[allow(unsafe_code)]
            // SAFETY: `mallopt(M_ARENA_MAX, 2)` is a process-wide glibc allocator
            // hint with no memory safety preconditions; called at startup before
            // background threads are created.
            unsafe {
                let _ = libc::mallopt(libc::M_ARENA_MAX, 2);
            }
        }
    }
}

/// Stage selection flags passed to [`apply_renderer_sandbox`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SandboxApplyOptions {
    /// Create isolated user, network, and mount namespaces.
    pub enable_namespaces: bool,
    /// Mount an empty read-only `tmpfs`, `pivot_root` into it, and detach the old root.
    pub enable_pivot_root: bool,
    /// Apply an empty Landlock V5 ruleset denying all path opens.
    pub enable_landlock: bool,
    /// Close file descriptors above `max_kept_fd` using `close_range`.
    pub close_extra_fds: bool,
    /// Compile and install the default-deny `seccomp-bpf` filter last.
    pub install_seccomp: bool,
    /// Allow continuing in degraded mode when Landlock is unsupported by the kernel.
    pub allow_degraded: bool,
    /// Optional parent PID checked immediately after `PR_SET_PDEATHSIG(SIGKILL)` to close the
    /// parent-exit race window.
    pub expected_parent_pid: Option<u32>,
}

impl SandboxApplyOptions {
    /// Return options enabling every renderer isolation stage in strict order.
    #[must_use]
    pub const fn strict() -> Self {
        Self {
            enable_namespaces: true,
            enable_pivot_root: true,
            enable_landlock: true,
            close_extra_fds: true,
            install_seccomp: true,
            allow_degraded: false,
            expected_parent_pid: None,
        }
    }

    /// Control whether `LandlockStatus::Unsupported` may proceed in degraded mode.
    #[must_use]
    pub const fn with_allow_degraded(mut self, allow: bool) -> Self {
        self.allow_degraded = allow;
        self
    }

    /// Require `getppid()` to match `expected_parent_pid` immediately after
    /// `PR_SET_PDEATHSIG(SIGKILL)`.
    #[must_use]
    pub const fn with_expected_parent_pid(mut self, expected_parent_pid: u32) -> Self {
        self.expected_parent_pid = Some(expected_parent_pid);
        self
    }

    /// Return the enabled sandbox stages in canonical [`KERNEL_SETUP_ORDER`].
    #[must_use]
    pub fn planned_stages(&self) -> Vec<SandboxStage> {
        let mut stages = Vec::with_capacity(KERNEL_SETUP_ORDER.len());
        for &stage in KERNEL_SETUP_ORDER {
            let enabled = match stage {
                SandboxStage::UnshareNamespaces => self.enable_namespaces,
                SandboxStage::PivotEmptyRoot => self.enable_pivot_root,
                SandboxStage::ApplyLandlock => self.enable_landlock,
                SandboxStage::CloseExtraFds => self.close_extra_fds,
                SandboxStage::DropPrivileges => true,
                SandboxStage::InstallSeccomp => self.install_seccomp,
            };
            if enabled {
                stages.push(stage);
            }
        }
        stages
    }
}

/// Summary returned after applying the requested sandbox stages.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SandboxReport {
    /// Platform sandbox backend that produced this report.
    pub backend: SandboxBackendKind,
    /// Whether isolation proceeded in degraded mode (for example unsupported Landlock).
    pub degraded: bool,
    /// Ordered stage labels executed on the calling thread or process.
    pub stages_applied: Vec<&'static str>,
    /// Landlock enforcement status when `enable_landlock` was set.
    pub landlock_status: Option<LandlockStatus>,
    /// Number of compiled BPF instructions installed when `install_seccomp` was set.
    pub seccomp_instructions: usize,
}

/// Apply the fail-closed or degraded policy for a reported [`LandlockStatus`].
///
/// When `status` is [`LandlockStatus::Unsupported`] and `allow_degraded` is `false`,
/// returns [`SandboxError::LandlockUnsupported`]. When `allow_degraded` is `true`,
/// records `Some(LandlockStatus::Unsupported)` and marks `report.degraded = true`.
pub fn apply_landlock_policy(
    status: LandlockStatus,
    allow_degraded: bool,
    report: &mut SandboxReport,
) -> Result<(), SandboxError> {
    report.landlock_status = Some(status);
    match status {
        LandlockStatus::Unsupported if !allow_degraded => Err(SandboxError::LandlockUnsupported),
        LandlockStatus::Unsupported => {
            report.degraded = true;
            Ok(())
        }
        LandlockStatus::FullyEnforced | LandlockStatus::PartiallyEnforced => {
            report.stages_applied.push("apply_landlock");
            Ok(())
        }
    }
}

#[cfg(target_os = "linux")]
fn stage_label(stage: SandboxStage) -> &'static str {
    match stage {
        SandboxStage::UnshareNamespaces => "unshare_namespaces",
        SandboxStage::PivotEmptyRoot => "pivot_empty_root",
        SandboxStage::ApplyLandlock => "apply_landlock",
        SandboxStage::CloseExtraFds => "close_extra_fds",
        SandboxStage::DropPrivileges => "drop_privileges",
        SandboxStage::InstallSeccomp => "install_seccomp",
    }
}

/// Derive the canonical `(granted_tier, enforced_by)` labels from a [`SandboxReport`].
#[must_use]
pub fn sandbox_enforcement_tier(report: &SandboxReport) -> (&'static str, &'static str) {
    let granted_tier = if !report.degraded
        && matches!(report.landlock_status, Some(LandlockStatus::FullyEnforced))
    {
        "kernel-lsm"
    } else if report.degraded {
        "degraded"
    } else {
        "none"
    };
    let enforced_by = if !report.degraded
        && matches!(
            report.landlock_status,
            Some(LandlockStatus::FullyEnforced | LandlockStatus::PartiallyEnforced)
        ) {
        "os"
    } else {
        "process"
    };
    (granted_tier, enforced_by)
}

/// Probe host kernel sandbox capabilities without mutating the calling process.
///
/// On Linux, probes Landlock ABI support via `landlock` without calling `restrict_self()`.
/// Records `backend`, `landlock_status`, `degraded` when `options.allow_degraded` permits
/// unsupported Landlock, and the configured stage labels.
#[must_use]
pub fn probe_sandbox_report(options: &SandboxApplyOptions) -> SandboxReport {
    #[cfg(target_os = "linux")]
    {
        let landlock_status = options
            .enable_landlock
            .then(crate::landlock::probe_landlock_status);
        let degraded =
            options.allow_degraded && matches!(landlock_status, Some(LandlockStatus::Unsupported));
        let stages_applied = options
            .planned_stages()
            .into_iter()
            .filter(|stage| {
                !(*stage == SandboxStage::ApplyLandlock
                    && matches!(landlock_status, Some(LandlockStatus::Unsupported)))
            })
            .map(stage_label)
            .collect();
        SandboxReport {
            backend: SandboxBackendKind::Linux,
            degraded,
            stages_applied,
            landlock_status,
            seccomp_instructions: 0,
        }
    }

    #[cfg(not(target_os = "linux"))]
    {
        let _ = options;
        SandboxReport {
            backend: SandboxBackendKind::Unsupported,
            degraded: false,
            stages_applied: Vec::new(),
            landlock_status: None,
            seccomp_instructions: 0,
        }
    }
}

/// Apply enabled renderer isolation stages in exact [`KERNEL_SETUP_ORDER`].
///
/// The calling process must invoke this before executing untrusted web content.
pub fn apply_renderer_sandbox(
    profile: &SandboxProfile,
    options: &SandboxApplyOptions,
    max_kept_fd: u32,
) -> Result<SandboxReport, SandboxError> {
    profile.check()?;
    if options.enable_pivot_root && !options.enable_namespaces {
        return Err(SandboxError::InvalidProfile(
            "enable_pivot_root requires enable_namespaces",
        ));
    }
    if max_kept_fd > profile.limits.max_open_fds {
        return Err(SandboxError::InvalidLimit(
            "max_kept_fd exceeds profile max_open_fds",
        ));
    }

    #[cfg(target_os = "linux")]
    {
        apply_linux(profile, options, max_kept_fd)
    }

    #[cfg(not(target_os = "linux"))]
    {
        let _ = (options, max_kept_fd);
        Err(SandboxError::UnsupportedPlatform)
    }
}

/// Parse `Threads:` from `/proc/self/status` and require a single-threaded process (`1`).
///
/// Rejects values other than `1` so `seccomp-bpf` installation cannot leave sibling threads
/// unsandboxed.
pub fn parse_proc_status_threads(status: &str) -> Result<u32, SandboxError> {
    for line in status.lines() {
        if let Some(raw) = line.strip_prefix("Threads:") {
            let count = raw.trim().parse::<u32>().map_err(|_| {
                SandboxError::InvalidProfile("invalid Threads count in /proc/self/status")
            })?;
            if count != 1 {
                return Err(SandboxError::InvalidProfile(
                    "renderer sandbox requires a single-threaded process (Threads: 1)",
                ));
            }
            return Ok(count);
        }
    }
    Err(SandboxError::InvalidProfile(
        "missing Threads line in /proc/self/status",
    ))
}

#[cfg(target_os = "linux")]
fn assert_single_threaded() -> Result<(), SandboxError> {
    let status =
        std::fs::read_to_string("/proc/self/status").map_err(|err| SandboxError::Syscall {
            stage: "assert_single_threaded",
            errno: err.raw_os_error().unwrap_or(libc::EIO),
        })?;
    let _ = parse_proc_status_threads(&status)?;
    Ok(())
}

#[cfg(target_os = "linux")]
fn apply_linux(
    profile: &SandboxProfile,
    options: &SandboxApplyOptions,
    max_kept_fd: u32,
) -> Result<SandboxReport, SandboxError> {
    // Assert single-threaded before pivot_root or Landlock hides /proc/self/status.
    assert_single_threaded()?;

    let mut report = SandboxReport {
        backend: SandboxBackendKind::Linux,
        degraded: false,
        stages_applied: Vec::with_capacity(KERNEL_SETUP_ORDER.len()),
        landlock_status: None,
        seccomp_instructions: 0,
    };

    for &stage in KERNEL_SETUP_ORDER {
        match stage {
            SandboxStage::UnshareNamespaces if options.enable_namespaces => {
                unshare_namespaces()?;
                report.stages_applied.push("unshare_namespaces");
            }
            SandboxStage::PivotEmptyRoot if options.enable_pivot_root => {
                pivot_empty_root()?;
                report.stages_applied.push("pivot_empty_root");
            }
            SandboxStage::ApplyLandlock if options.enable_landlock => {
                let status = crate::landlock::apply_empty_landlock_ruleset()?;
                apply_landlock_policy(status, options.allow_degraded, &mut report)?;
            }
            SandboxStage::CloseExtraFds if options.close_extra_fds => {
                close_extra_fds(max_kept_fd)?;
                report.stages_applied.push("close_extra_fds");
            }
            SandboxStage::DropPrivileges => {
                drop_privileges(options.expected_parent_pid)?;
                report.stages_applied.push("drop_privileges");
            }
            SandboxStage::InstallSeccomp if options.install_seccomp => {
                let program = crate::seccomp::build_renderer_seccomp_filter(profile)?;
                report.seccomp_instructions = program.len();
                crate::seccomp::install_seccomp_filter(&program)?;
                report.stages_applied.push("install_seccomp");
            }
            _ => {}
        }
    }

    Ok(report)
}

#[cfg(target_os = "linux")]
fn last_syscall_error(stage: &'static str) -> SandboxError {
    let errno = std::io::Error::last_os_error()
        .raw_os_error()
        .unwrap_or(libc::EIO);
    SandboxError::Syscall { stage, errno }
}

#[cfg(target_os = "linux")]
fn write_proc_map(stage: &'static str, path: &str, contents: &str) -> Result<(), SandboxError> {
    std::fs::write(path, contents).map_err(|err| SandboxError::Syscall {
        stage,
        errno: err.raw_os_error().unwrap_or(libc::EIO),
    })
}

#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
fn unshare_namespaces() -> Result<(), SandboxError> {
    // SAFETY: `geteuid` takes no arguments and always succeeds.
    let euid = unsafe { libc::geteuid() };
    // SAFETY: `getegid` takes no arguments and always succeeds.
    let egid = unsafe { libc::getegid() };

    let flags = libc::CLONE_NEWUSER | libc::CLONE_NEWNET | libc::CLONE_NEWNS;
    // SAFETY: `unshare` takes only integer namespace flags and performs no pointer dereference.
    let rc = unsafe { libc::unshare(flags) };
    if rc != 0 {
        return Err(last_syscall_error("unshare_namespaces"));
    }

    write_proc_map(
        "unshare_namespaces.setgroups",
        "/proc/self/setgroups",
        "deny",
    )?;
    let uid_map = format!("0 {euid} 1\n");
    write_proc_map("unshare_namespaces.uid_map", "/proc/self/uid_map", &uid_map)?;
    let gid_map = format!("0 {egid} 1\n");
    write_proc_map("unshare_namespaces.gid_map", "/proc/self/gid_map", &gid_map)?;
    Ok(())
}

#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
fn pivot_empty_root() -> Result<(), SandboxError> {
    let root = c"/";
    let mountpoint = c"/tmp";
    let tmpfs = c"tmpfs";
    let opts = c"size=0,mode=0755";

    // SAFETY: All C-string pointers are `'static` NUL-terminated literals; null pointers are valid
    // for ignored `mount` arguments.
    let rc = unsafe {
        libc::mount(
            std::ptr::null(),
            root.as_ptr(),
            std::ptr::null(),
            libc::MS_REC | libc::MS_PRIVATE,
            std::ptr::null(),
        )
    };
    if rc != 0 {
        return Err(last_syscall_error("pivot_empty_root.make_private"));
    }

    // SAFETY: All C-string pointers are `'static` NUL-terminated literals; `tmpfs` reads `opts` as
    // a NUL-terminated string. Mounting on `/tmp` avoids mutating `/` directly.
    let rc = unsafe {
        libc::mount(
            tmpfs.as_ptr(),
            mountpoint.as_ptr(),
            tmpfs.as_ptr(),
            libc::MS_NOSUID | libc::MS_NODEV | libc::MS_NOEXEC,
            opts.as_ptr().cast(),
        )
    };
    if rc != 0 {
        return Err(last_syscall_error("pivot_empty_root.mount_tmpfs"));
    }

    // SAFETY: `chdir("/tmp")` takes a `'static` NUL-terminated path literal.
    let rc = unsafe { libc::chdir(mountpoint.as_ptr()) };
    if rc != 0 {
        return Err(last_syscall_error("pivot_empty_root.chdir_tmpfs"));
    }

    // SAFETY: `pivot_root(".", ".")` takes two `'static` NUL-terminated paths inside the new
    // mount namespace to swap and detach the old root without writing outside memory.
    let rc = unsafe { libc::syscall(libc::SYS_pivot_root, c".".as_ptr(), c".".as_ptr()) };
    if rc != 0 {
        return Err(last_syscall_error("pivot_empty_root.pivot_root"));
    }

    // SAFETY: `umount2(".", MNT_DETACH)` detaches the stacked old root using a `'static` literal.
    let rc = unsafe { libc::umount2(c".".as_ptr(), libc::MNT_DETACH) };
    if rc != 0 {
        return Err(last_syscall_error("pivot_empty_root.umount_old"));
    }

    // SAFETY: `chdir("/")` takes a `'static` NUL-terminated path literal.
    let rc = unsafe { libc::chdir(root.as_ptr()) };
    if rc != 0 {
        return Err(last_syscall_error("pivot_empty_root.chdir"));
    }

    // SAFETY: Remounting the empty `tmpfs` root read-only uses a `'static` literal and null
    // ignored pointers.
    let rc = unsafe {
        libc::mount(
            std::ptr::null(),
            root.as_ptr(),
            std::ptr::null(),
            libc::MS_REMOUNT | libc::MS_RDONLY | libc::MS_NOSUID | libc::MS_NODEV | libc::MS_NOEXEC,
            std::ptr::null(),
        )
    };
    if rc != 0 {
        return Err(last_syscall_error("pivot_empty_root.remount_ro"));
    }

    Ok(())
}

#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
fn close_extra_fds(max_kept_fd: u32) -> Result<(), SandboxError> {
    if max_kept_fd == u32::MAX {
        return Ok(());
    }
    let first = max_kept_fd.saturating_add(1);
    // SAFETY: `SYS_close_range` accepts three integer arguments (`first`, `last`, `flags`) and
    // closes only descriptors strictly above `max_kept_fd`.
    let rc = unsafe { libc::syscall(libc::SYS_close_range, first, u32::MAX, 0u32) };
    if rc != 0 {
        return Err(last_syscall_error("close_extra_fds"));
    }
    Ok(())
}

#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
fn clear_capability_sets() -> Result<(), SandboxError> {
    const LINUX_CAPABILITY_VERSION_3: u32 = 0x2008_0522;

    #[repr(C)]
    struct CapUserHeader {
        version: u32,
        pid: i32,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CapUserData {
        effective: u32,
        permitted: u32,
        inheritable: u32,
    }

    let header = CapUserHeader {
        version: LINUX_CAPABILITY_VERSION_3,
        pid: 0,
    };
    let data = [CapUserData {
        effective: 0,
        permitted: 0,
        inheritable: 0,
    }; 2];

    // SAFETY: `header` and `data` match the Linux `capset(2)` v3 ABI and remain
    // valid for the duration of the syscall.
    let rc = unsafe { libc::syscall(libc::SYS_capset, &raw const header, data.as_ptr()) };
    if rc != 0 {
        return Err(last_syscall_error("drop_privileges.capset_zero"));
    }
    Ok(())
}

#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
fn drop_privileges(expected_parent_pid: Option<u32>) -> Result<(), SandboxError> {
    // SAFETY: `PR_CAP_AMBIENT` with `PR_CAP_AMBIENT_CLEAR_ALL` takes integer arguments only.
    let rc = unsafe {
        libc::prctl(
            libc::PR_CAP_AMBIENT,
            libc::PR_CAP_AMBIENT_CLEAR_ALL,
            0,
            0,
            0,
        )
    };
    if rc != 0 {
        return Err(last_syscall_error("drop_privileges.clear_ambient_caps"));
    }

    for cap in 0..=63u64 {
        // SAFETY: `PR_CAPBSET_DROP` takes an integer capability number only.
        let rc = unsafe { libc::prctl(libc::PR_CAPBSET_DROP, cap, 0, 0, 0) };
        if rc != 0 {
            let err = last_syscall_error("drop_privileges.drop_bounding_cap");
            if matches!(err, SandboxError::Syscall { errno, .. } if errno == libc::EINVAL) {
                break;
            }
            return Err(err);
        }
    }

    clear_capability_sets()?;

    // SAFETY: `PR_SET_NO_NEW_PRIVS` takes integer arguments only.
    let rc = unsafe { libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) };
    if rc != 0 {
        return Err(last_syscall_error("drop_privileges.no_new_privs"));
    }

    // SAFETY: `PR_SET_PDEATHSIG` takes a valid signal number (`SIGKILL`) and integer zeros.
    let rc = unsafe { libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL, 0, 0, 0) };
    if rc != 0 {
        return Err(last_syscall_error("drop_privileges.pdeathsig"));
    }

    if let Some(expected) = expected_parent_pid {
        // SAFETY: `getppid` takes no arguments and always succeeds.
        let ppid = unsafe { libc::getppid() };
        if ppid <= 0 || ppid as u32 != expected {
            return Err(SandboxError::InvalidProfile(
                "parent exited before PR_SET_PDEATHSIG completed",
            ));
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn empty_report() -> SandboxReport {
        SandboxReport {
            backend: SandboxBackendKind::Linux,
            degraded: false,
            stages_applied: Vec::new(),
            landlock_status: None,
            seccomp_instructions: 0,
        }
    }

    #[test]
    fn strict_options_disable_degraded_mode_by_default() {
        let strict = SandboxApplyOptions::strict();
        assert!(!strict.allow_degraded);
        let degraded = strict.with_allow_degraded(true);
        assert!(degraded.allow_degraded);
    }

    #[test]
    fn landlock_unsupported_fails_closed_unless_degraded_enabled() {
        let mut strict_report = empty_report();
        let err = apply_landlock_policy(LandlockStatus::Unsupported, false, &mut strict_report)
            .expect_err("strict mode must reject unsupported landlock");
        assert_eq!(err, SandboxError::LandlockUnsupported);
        assert_eq!(
            strict_report.landlock_status,
            Some(LandlockStatus::Unsupported)
        );
        assert!(!strict_report.degraded);
        assert!(strict_report.stages_applied.is_empty());

        let mut degraded_report = empty_report();
        apply_landlock_policy(LandlockStatus::Unsupported, true, &mut degraded_report)
            .expect("degraded mode must accept unsupported landlock");
        assert_eq!(
            degraded_report.landlock_status,
            Some(LandlockStatus::Unsupported)
        );
        assert!(degraded_report.degraded);
        assert!(degraded_report.stages_applied.is_empty());
    }

    #[test]
    fn landlock_enforced_records_stage_without_degraded_flag() {
        let mut report = empty_report();
        apply_landlock_policy(LandlockStatus::FullyEnforced, false, &mut report)
            .expect("enforced landlock succeeds");
        assert_eq!(report.landlock_status, Some(LandlockStatus::FullyEnforced));
        assert!(!report.degraded);
        assert_eq!(report.stages_applied, vec!["apply_landlock"]);
    }

    #[test]
    fn probe_sandbox_report_is_non_mutating_and_records_configured_stages() {
        let options = SandboxApplyOptions {
            enable_landlock: false,
            allow_degraded: true,
            ..SandboxApplyOptions::strict()
        };
        let report = probe_sandbox_report(&options);
        #[cfg(target_os = "linux")]
        {
            assert_eq!(report.backend, SandboxBackendKind::Linux);
            assert_eq!(report.landlock_status, None);
            assert!(!report.degraded);
            assert_eq!(
                report.stages_applied,
                vec![
                    "unshare_namespaces",
                    "pivot_empty_root",
                    "close_extra_fds",
                    "drop_privileges",
                    "install_seccomp",
                ]
            );
        }
        #[cfg(not(target_os = "linux"))]
        {
            assert_eq!(report.backend, SandboxBackendKind::Unsupported);
            assert_eq!(report.landlock_status, None);
            assert!(!report.degraded);
            assert!(report.stages_applied.is_empty());
        }
    }
}
