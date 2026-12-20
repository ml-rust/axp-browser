//! Cross-OS sandbox policy and probe bridge powered by `sandboxr`.

use sandboxr::macos::SeatbeltProfile;
use sandboxr::windows::WindowsSandboxConfig;
use sandboxr::{SandboxPolicy, SandboxReport, default_backend};

use crate::error::SandboxError;
use crate::profile::SandboxProfile;

const BYTES_PER_MIB: u64 = 1024 * 1024;

/// Convert a renderer [`SandboxProfile`] into a fail-closed [`SandboxPolicy`].
///
/// Network access, subprocess spawning, and degraded fallback stay disabled.
/// The renderer heap cap is mapped to `memory_limit_bytes`.
#[must_use]
pub fn build_sandboxr_policy(profile: &SandboxProfile) -> SandboxPolicy {
    let memory_limit_bytes = u64::from(profile.limits.max_heap_mib).saturating_mul(BYTES_PER_MIB);
    SandboxPolicy::strict()
        .with_network(false)
        .with_subprocesses(false)
        .with_memory_limit(memory_limit_bytes)
        .with_allow_degraded(false)
}

/// Probe native sandbox capabilities on the active OS through `sandboxr`.
#[must_use]
pub fn probe_cross_os_sandbox() -> SandboxReport {
    default_backend().probe()
}

/// Generate a fail-closed macOS Seatbelt SBPL policy string for `profile`.
pub fn generate_seatbelt_profile(profile: &SandboxProfile) -> Result<String, SandboxError> {
    let policy = build_sandboxr_policy(profile);
    let seatbelt = SeatbeltProfile::from_policy(&policy)
        .map_err(|err| SandboxError::Seccomp(format!("seatbelt policy error: {err}")))?;
    Ok(seatbelt.as_str().to_owned())
}

/// Translate `profile` into a declarative Windows AppContainer / Job Object config.
#[must_use]
pub fn build_windows_sandbox_config(profile: &SandboxProfile) -> WindowsSandboxConfig {
    let policy = build_sandboxr_policy(profile);
    WindowsSandboxConfig::from_policy(&policy)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bridge_builds_fail_closed_policy() {
        let profile = SandboxProfile::default();
        let policy = build_sandboxr_policy(&profile);
        assert!(!policy.allow_network);
        assert!(!policy.allow_subprocesses);
        assert!(!policy.allow_degraded);
        assert!(policy.allow_read_paths.is_empty());
        assert!(policy.allow_write_paths.is_empty());
        assert_eq!(
            policy.memory_limit_bytes,
            Some(u64::from(profile.limits.max_heap_mib) * BYTES_PER_MIB)
        );
    }

    #[test]
    fn seatbelt_and_windows_configs_are_fail_closed() {
        let profile = SandboxProfile::default();
        let sbpl = generate_seatbelt_profile(&profile);
        assert!(sbpl.is_ok());
        let sbpl = sbpl.unwrap_or_default();
        assert!(sbpl.contains("(deny default)"));
        assert!(!sbpl.contains("(allow network*)"));
        assert!(!sbpl.contains("(allow process-fork)"));

        let win = build_windows_sandbox_config(&profile);
        assert!(win.use_app_container);
        assert!(win.restricted_token);
        assert!(!win.allow_network_capability);
        assert!(!win.allow_subprocesses);
        assert_eq!(win.active_process_limit, Some(1));
    }

    #[test]
    fn probe_reports_current_os() {
        let report = probe_cross_os_sandbox();
        assert_eq!(report.os, std::env::consts::OS);
    }
}
