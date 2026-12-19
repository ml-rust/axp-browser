//! Ordered application of the Linux renderer sandbox stages.

use crate::error::SandboxError;
use crate::landlock::LandlockStatus;
use crate::profile::{KERNEL_SETUP_ORDER, SandboxProfile, SandboxStage};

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
            expected_parent_pid: None,
        }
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
    /// Ordered stage labels executed on the calling thread or process.
    pub stages_applied: Vec<&'static str>,
    /// Landlock enforcement status when `enable_landlock` was set.
    pub landlock_status: Option<LandlockStatus>,
    /// Number of compiled BPF instructions installed when `install_seccomp` was set.
    pub seccomp_instructions: usize,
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
                report.landlock_status = Some(status);
                report.stages_applied.push("apply_landlock");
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
    // SAFETY: `geteuid` and `getegid` take no arguments and always succeed.
    let euid = unsafe { libc::geteuid() };
    // SAFETY: `getegid` takes no arguments and always succeed.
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
