//! Default-deny Linux `seccomp-bpf` syscall allowlist for renderer processes.

use std::collections::BTreeMap;

use seccompiler::{
    BpfProgram, SeccompAction, SeccompCmpArgLen, SeccompCmpOp, SeccompCondition, SeccompFilter,
    SeccompRule, TargetArch,
};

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
    libc::SYS_readv,
    libc::SYS_writev,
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
    libc::SYS_epoll_create1,
    #[cfg(target_arch = "x86_64")]
    libc::SYS_epoll_wait,
    libc::SYS_epoll_pwait,
    libc::SYS_epoll_ctl,
    libc::SYS_eventfd2,
    libc::SYS_pipe2,
    #[cfg(target_arch = "x86_64")]
    libc::SYS_poll,
    libc::SYS_ppoll,
    libc::SYS_close,
    libc::SYS_fcntl,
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

/// Build a `seccomp-bpf` rule allowing `mmap`/`mprotect` only when `PROT_EXEC` is clear.
fn allow_non_exec_prot_rule() -> Result<SeccompRule, SandboxError> {
    let cond = SeccompCondition::new(
        2,
        SeccompCmpArgLen::Dword,
        SeccompCmpOp::MaskedEq(libc::PROT_EXEC as u64),
        0,
    )
    .map_err(|err| SandboxError::Seccomp(err.to_string()))?;
    SeccompRule::new(vec![cond]).map_err(|err| SandboxError::Seccomp(err.to_string()))
}

/// Build two OR-ed `seccomp-bpf` rules enforcing W^X on `mmap`/`mprotect` arg 2 (`prot`).
///
/// Permits mappings when either `PROT_WRITE` is clear or `PROT_EXEC` is clear, so RW and RX
/// transitions succeed while simultaneous `PROT_WRITE | PROT_EXEC` returns `EPERM`.
fn allow_wx_prot_rules() -> Result<Vec<SeccompRule>, SandboxError> {
    let no_write = SeccompCondition::new(
        2,
        SeccompCmpArgLen::Dword,
        SeccompCmpOp::MaskedEq(libc::PROT_WRITE as u64),
        0,
    )
    .map_err(|err| SandboxError::Seccomp(err.to_string()))?;
    let no_exec = SeccompCondition::new(
        2,
        SeccompCmpArgLen::Dword,
        SeccompCmpOp::MaskedEq(libc::PROT_EXEC as u64),
        0,
    )
    .map_err(|err| SandboxError::Seccomp(err.to_string()))?;
    Ok(vec![
        SeccompRule::new(vec![no_write]).map_err(|err| SandboxError::Seccomp(err.to_string()))?,
        SeccompRule::new(vec![no_exec]).map_err(|err| SandboxError::Seccomp(err.to_string()))?,
    ])
}

/// Compile a default-deny `seccomp-bpf` filter for the supplied renderer profile.
///
/// Checks `profile` invariants before compiling so `AF_UNIX` socket creation is
/// always denied.
///
/// Under the default interpreter-only profile (`allow_jit == false`), `mmap` and
/// `mprotect` reject calls with `PROT_EXEC` set. Setting `allow_jit == true`
/// permits separate RW and RX mappings for JIT engines while still rejecting
/// simultaneous `PROT_WRITE | PROT_EXEC` via strict W^X rules.
pub fn build_renderer_seccomp_filter(profile: &SandboxProfile) -> Result<BpfProgram, SandboxError> {
    profile.check()?;

    let mut rules: BTreeMap<i64, Vec<SeccompRule>> = BTreeMap::new();
    for &syscall_nr in ALLOWED_SYSCALLS {
        let syscall_rules = if syscall_nr == libc::SYS_mmap || syscall_nr == libc::SYS_mprotect {
            if profile.allow_jit {
                allow_wx_prot_rules()?
            } else {
                vec![allow_non_exec_prot_rule()?]
            }
        } else {
            Vec::new()
        };
        rules.insert(syscall_nr, syscall_rules);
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
