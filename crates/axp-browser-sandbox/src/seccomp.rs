//! Default-deny Linux `seccomp-bpf` syscall allowlist for renderer processes.

use std::collections::BTreeMap;

use seccompiler::{BpfProgram, SeccompAction, SeccompFilter, SeccompRule, TargetArch};

use crate::error::SandboxError;
use crate::profile::SandboxProfile;

/// Minimal syscall numbers allowed inside a sandboxed renderer process.
///
/// Explicitly excludes socket creation (`socket`, `socketpair`, `connect`,
/// `bind`, `listen`, `accept`, `accept4`), filesystem opens (`open`, `openat`,
/// `openat2`), execution (`execve`, `execveat`), process/namespace creation
/// (`clone`, `fork`, `vfork`, `unshare`, `setns`), and mount operations
/// (`mount`, `pivot_root`, `chroot`).
const ALLOWED_SYSCALLS: &[i64] = &[
    libc::SYS_read,
    libc::SYS_write,
    libc::SYS_recvmsg,
    libc::SYS_sendmsg,
    libc::SYS_mmap,
    libc::SYS_mprotect,
    libc::SYS_munmap,
    libc::SYS_madvise,
    libc::SYS_brk,
    libc::SYS_futex,
    libc::SYS_clock_gettime,
    libc::SYS_gettimeofday,
    #[cfg(target_arch = "x86_64")]
    libc::SYS_epoll_wait,
    libc::SYS_epoll_pwait,
    libc::SYS_epoll_ctl,
    #[cfg(target_arch = "x86_64")]
    libc::SYS_poll,
    libc::SYS_ppoll,
    libc::SYS_close,
    libc::SYS_fstat,
    libc::SYS_lseek,
    libc::SYS_rt_sigaction,
    libc::SYS_rt_sigprocmask,
    libc::SYS_rt_sigreturn,
    libc::SYS_sigaltstack,
    libc::SYS_sched_yield,
    libc::SYS_getpid,
    libc::SYS_gettid,
    libc::SYS_getrandom,
    libc::SYS_exit,
    libc::SYS_exit_group,
];

/// Compile a default-deny `seccomp-bpf` filter for the supplied renderer profile.
///
/// Checks `profile` invariants before compiling so `AF_UNIX` socket creation is
/// always denied.
pub fn build_renderer_seccomp_filter(profile: &SandboxProfile) -> Result<BpfProgram, SandboxError> {
    profile.check()?;

    let mut rules: BTreeMap<i64, Vec<SeccompRule>> = BTreeMap::new();
    for &syscall_nr in ALLOWED_SYSCALLS {
        rules.insert(syscall_nr, Vec::new());
    }

    let arch = TargetArch::try_from(std::env::consts::ARCH)
        .map_err(|err| SandboxError::Seccomp(err.to_string()))?;

    let filter = SeccompFilter::new(
        rules,
        SeccompAction::Errno(libc::EPERM as u32),
        SeccompAction::Allow,
        arch,
    )
    .map_err(|err| SandboxError::Seccomp(err.to_string()))?;

    BpfProgram::try_from(filter).map_err(|err| SandboxError::Seccomp(err.to_string()))
}

/// Install a compiled `seccomp-bpf` program on the calling thread.
pub fn install_seccomp_filter(program: &BpfProgram) -> Result<(), SandboxError> {
    seccompiler::apply_filter(program).map_err(|err| SandboxError::Seccomp(err.to_string()))
}
