//! Cross-OS trait boundary for renderer sandbox backends.

#[cfg(target_os = "linux")]
use crate::apply::apply_renderer_sandbox;
use crate::apply::{SandboxApplyOptions, SandboxReport};
use crate::error::SandboxError;
use crate::profile::SandboxProfile;

/// Platform identifier reported by a [`SandboxBackend`] and stored in [`SandboxReport`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SandboxBackendKind {
    /// Linux namespaces, `pivot_root`, Landlock, and `seccomp-bpf` backend.
    Linux,
    /// macOS Seatbelt backend (placeholder identifier for cross-OS reporting).
    MacOs,
    /// Windows AppContainer backend (placeholder identifier for cross-OS reporting).
    Windows,
    /// Platform without an implemented renderer sandbox backend.
    Unsupported,
}

impl SandboxBackendKind {
    /// Return the stable lowercase string identifier for this backend kind.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Linux => "linux",
            Self::MacOs => "macos",
            Self::Windows => "windows",
            Self::Unsupported => "unsupported",
        }
    }
}

/// Platform-agnostic interface for applying renderer process isolation.
pub trait SandboxBackend {
    /// Return the backend kind implemented by this instance.
    fn kind(&self) -> SandboxBackendKind;

    /// Apply `profile` using `options`, preserving descriptors `0..=max_kept_fd`.
    fn apply(
        &self,
        profile: &SandboxProfile,
        options: &SandboxApplyOptions,
        max_kept_fd: u32,
    ) -> Result<SandboxReport, SandboxError>;
}

/// Linux sandbox backend delegating to [`apply_renderer_sandbox`].
#[cfg(target_os = "linux")]
#[derive(Debug, Default, Clone, Copy)]
pub struct LinuxSandboxBackend;

#[cfg(target_os = "linux")]
impl SandboxBackend for LinuxSandboxBackend {
    fn kind(&self) -> SandboxBackendKind {
        SandboxBackendKind::Linux
    }

    fn apply(
        &self,
        profile: &SandboxProfile,
        options: &SandboxApplyOptions,
        max_kept_fd: u32,
    ) -> Result<SandboxReport, SandboxError> {
        apply_renderer_sandbox(profile, options, max_kept_fd)
    }
}

/// Fail-closed sandbox backend for platforms without native isolation support.
#[cfg(not(target_os = "linux"))]
#[derive(Debug, Default, Clone, Copy)]
pub struct UnsupportedSandboxBackend;

#[cfg(not(target_os = "linux"))]
impl SandboxBackend for UnsupportedSandboxBackend {
    fn kind(&self) -> SandboxBackendKind {
        SandboxBackendKind::Unsupported
    }

    fn apply(
        &self,
        _profile: &SandboxProfile,
        _options: &SandboxApplyOptions,
        _max_kept_fd: u32,
    ) -> Result<SandboxReport, SandboxError> {
        Err(SandboxError::UnsupportedPlatform)
    }
}

/// Return the default [`SandboxBackend`] for the current target operating system.
#[must_use]
pub fn default_sandbox_backend() -> Box<dyn SandboxBackend> {
    #[cfg(target_os = "linux")]
    {
        Box::new(LinuxSandboxBackend)
    }
    #[cfg(not(target_os = "linux"))]
    {
        Box::new(UnsupportedSandboxBackend)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_backend_matches_target_os() {
        let backend = default_sandbox_backend();
        #[cfg(target_os = "linux")]
        assert_eq!(backend.kind(), SandboxBackendKind::Linux);
        #[cfg(not(target_os = "linux"))]
        assert_eq!(backend.kind(), SandboxBackendKind::Unsupported);
    }
}
