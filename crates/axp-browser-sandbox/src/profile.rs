//! Strict Linux renderer sandbox profile and kernel setup order.

use crate::error::SandboxError;

/// Maximum inherited file descriptors allowed inside a sandboxed renderer.
pub const DEFAULT_MAX_OPEN_FDS: u32 = 16;

/// Kernel setup stages executed in exact order post-`exec` in the single-threaded child process.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SandboxStage {
    /// Isolate user, network, and mount namespaces (`CLONE_NEWUSER | CLONE_NEWNET | CLONE_NEWNS`).
    UnshareNamespaces,
    /// Bind an empty read-only tmpfs, `pivot_root` into it, and unmount the old root.
    PivotEmptyRoot,
    /// Apply an empty Landlock ruleset denying all filesystem opens.
    ApplyLandlock,
    /// Close every FD above the pre-inherited IPC socketpair and read-only font map.
    CloseExtraFds,
    /// Set `PR_SET_NO_NEW_PRIVS`, drop capabilities, and bind `PR_SET_PDEATHSIG(SIGKILL)`.
    DropPrivileges,
    /// Install the default-deny `seccomp-bpf` allowlist blocking `socket`/`connect`/`AF_UNIX`.
    InstallSeccomp,
}

/// Canonical kernel setup order that every renderer spawn must follow.
pub const KERNEL_SETUP_ORDER: &[SandboxStage] = &[
    SandboxStage::UnshareNamespaces,
    SandboxStage::PivotEmptyRoot,
    SandboxStage::ApplyLandlock,
    SandboxStage::CloseExtraFds,
    SandboxStage::DropPrivileges,
    SandboxStage::InstallSeccomp,
];

/// Resource caps enforced per sandboxed renderer process.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RendererLimits {
    /// Maximum JS heap size in MiB.
    pub max_heap_mib: u32,
    /// Maximum inherited file descriptors kept open across `close_range`.
    pub max_open_fds: u32,
}

impl Default for RendererLimits {
    fn default() -> Self {
        Self {
            max_heap_mib: 256,
            max_open_fds: DEFAULT_MAX_OPEN_FDS,
        }
    }
}

/// Immutable renderer sandbox profile checked before process launch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SandboxProfile {
    /// Whether `AF_UNIX` socket creation is denied by the seccomp filter.
    pub deny_unix_sockets: bool,
    /// Whether `mmap`/`mprotect` may request `PROT_EXEC` for JIT compilation.
    ///
    /// Defaults to `false` (interpreter-only profile) so untrusted renderer
    /// processes cannot map writable+executable pages. Enabling `true` widens
    /// the `seccomp-bpf` surface for JIT engines and requires explicit opt-in.
    pub allow_jit: bool,
    /// Resource limits applied to the renderer child.
    pub limits: RendererLimits,
}

impl Default for SandboxProfile {
    fn default() -> Self {
        Self {
            deny_unix_sockets: true,
            allow_jit: false,
            limits: RendererLimits::default(),
        }
    }
}

impl SandboxProfile {
    /// Check that the profile satisfies strict renderer isolation invariants.
    pub fn check(&self) -> Result<(), SandboxError> {
        if !cfg!(target_os = "linux") {
            return Err(SandboxError::UnsupportedPlatform);
        }
        if !self.deny_unix_sockets {
            return Err(SandboxError::InvalidLimit(
                "renderer sandbox must deny AF_UNIX socket creation",
            ));
        }
        if self.limits.max_heap_mib == 0 {
            return Err(SandboxError::InvalidLimit("max_heap_mib must be positive"));
        }
        if self.limits.max_open_fds < 2 {
            return Err(SandboxError::InvalidLimit(
                "max_open_fds must allow inherited IPC and font descriptors",
            ));
        }
        Ok(())
    }

    /// Return the mandatory kernel setup stages in execution order.
    #[must_use]
    pub const fn stages(&self) -> &'static [SandboxStage] {
        KERNEL_SETUP_ORDER
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_profile_checks_and_orders_seccomp_last() -> Result<(), SandboxError> {
        let profile = SandboxProfile::default();
        if cfg!(target_os = "linux") {
            profile.check()?;
        }
        assert_eq!(
            profile.stages().first(),
            Some(&SandboxStage::UnshareNamespaces)
        );
        assert_eq!(profile.stages().last(), Some(&SandboxStage::InstallSeccomp));
        Ok(())
    }

    #[test]
    fn allowing_unix_sockets_is_rejected() {
        let profile = SandboxProfile {
            deny_unix_sockets: false,
            ..SandboxProfile::default()
        };
        assert!(profile.check().is_err());
    }
}
