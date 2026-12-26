//! Cross-OS sandbox policy and probe bridge powered by `sandboxr`.

#[cfg(target_os = "macos")]
use sandboxr::SandboxBackend as _;
#[cfg(target_os = "linux")]
use sandboxr::SandboxStatus;
#[cfg(not(target_os = "windows"))]
use sandboxr::default_backend;
#[cfg(target_os = "macos")]
use sandboxr::macos::MacOsSandboxBackend;
use sandboxr::macos::SeatbeltProfile;
use sandboxr::windows::WindowsSandboxConfig;
use sandboxr::{SandboxPolicy, SandboxReport};

use crate::error::SandboxError;
#[cfg(target_os = "linux")]
use crate::landlock::LandlockStatus;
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
    #[cfg(target_os = "windows")]
    {
        crate::windows_apply::probe_windows_sandbox()
    }
    #[cfg(not(target_os = "windows"))]
    {
        default_backend().probe()
    }
}

fn validate_profile_invariants(profile: &SandboxProfile) -> Result<(), SandboxError> {
    if !profile.deny_unix_sockets {
        return Err(SandboxError::InvalidLimit(
            "renderer sandbox must deny AF_UNIX socket creation",
        ));
    }
    if profile.limits.max_heap_mib == 0 {
        return Err(SandboxError::InvalidLimit("max_heap_mib must be positive"));
    }
    if profile.limits.max_open_fds < 2 {
        return Err(SandboxError::InvalidLimit(
            "max_open_fds must allow inherited IPC and font descriptors",
        ));
    }
    Ok(())
}

/// Generate a fail-closed macOS Seatbelt SBPL policy string for `profile`.
pub fn generate_seatbelt_profile(profile: &SandboxProfile) -> Result<String, SandboxError> {
    validate_profile_invariants(profile)?;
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

/// Apply cross-OS renderer isolation for `profile`.
///
/// On Linux, delegates to [`crate::apply_renderer_sandbox`] with strict options
/// so namespaces, empty root, Landlock, `close_range`, privilege drop, and
/// `seccomp-bpf` run in canonical order, returning a normalized
/// [`sandboxr::SandboxReport`]. On macOS and Windows, enforces the fail-closed
/// policy from [`build_sandboxr_policy`] via [`sandboxr::default_backend`].
pub fn apply_cross_os_sandbox(profile: &SandboxProfile) -> Result<SandboxReport, SandboxError> {
    #[cfg(target_os = "linux")]
    {
        let options = crate::apply::SandboxApplyOptions::strict();
        let report =
            crate::apply::apply_renderer_sandbox(profile, &options, profile.limits.max_open_fds)?;
        Ok(linux_report_to_sandboxr(&report))
    }

    #[cfg(target_os = "macos")]
    {
        validate_profile_invariants(profile)?;
        let policy = build_sandboxr_policy(profile);
        let report = MacOsSandboxBackend::new()
            .apply(&policy)
            .map_err(map_sandboxr_error)?;
        if !report.is_enforced() || !report.seatbelt_enforced {
            return Err(SandboxError::Seccomp(
                "macOS Seatbelt sandbox did not report enforced status".to_owned(),
            ));
        }
        Ok(report)
    }

    #[cfg(target_os = "windows")]
    {
        validate_profile_invariants(profile)?;
        let policy = build_sandboxr_policy(profile);
        let config = build_windows_sandbox_config(profile);
        let report =
            crate::windows_apply::apply_windows_self_sandbox(&config, policy.allow_degraded)?;
        if !policy.allow_degraded && (!report.is_enforced() || !report.appcontainer_enforced) {
            return Err(SandboxError::Seccomp(
                "Windows sandbox did not report enforced AppContainer status".to_owned(),
            ));
        }
        Ok(report)
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        validate_profile_invariants(profile)?;
        let _ = build_sandboxr_policy(profile);
        Err(SandboxError::UnsupportedPlatform)
    }
}

#[cfg(target_os = "linux")]
fn linux_report_to_sandboxr(report: &crate::apply::SandboxReport) -> SandboxReport {
    let landlock_abi = match report.landlock_status {
        Some(LandlockStatus::FullyEnforced) => Some(5),
        Some(LandlockStatus::PartiallyEnforced) => Some(1),
        Some(LandlockStatus::Unsupported) | None => None,
    };
    let status = if report.degraded {
        SandboxStatus::Degraded("landlock unsupported on running kernel".to_owned())
    } else {
        SandboxStatus::Enforced
    };
    SandboxReport {
        os: std::env::consts::OS,
        backend: report.backend.as_str(),
        landlock_abi,
        seccomp_enforced: report.seccomp_instructions > 0,
        namespaces_enforced: report.stages_applied.contains(&"unshare_namespaces"),
        seatbelt_enforced: false,
        appcontainer_enforced: false,
        status,
    }
}

#[cfg(target_os = "macos")]
fn map_sandboxr_error(err: sandboxr::SandboxError) -> SandboxError {
    match err {
        sandboxr::SandboxError::Unsupported(_) => SandboxError::UnsupportedPlatform,
        sandboxr::SandboxError::InvalidPolicy(msg) => {
            SandboxError::InvalidProfile(if msg.is_empty() {
                "invalid sandboxr policy"
            } else {
                "sandboxr policy rejected"
            })
        }
        sandboxr::SandboxError::EnforcementUnavailable(msg) => {
            SandboxError::Seccomp(format!("sandbox enforcement unavailable: {msg}"))
        }
        sandboxr::SandboxError::Landlock(msg) => SandboxError::Landlock(msg),
        sandboxr::SandboxError::Seccomp(msg) => SandboxError::Seccomp(msg),
        sandboxr::SandboxError::Syscall { stage, errno } => SandboxError::Syscall { stage, errno },
        sandboxr::SandboxError::Seatbelt(msg) => {
            SandboxError::Seccomp(format!("seatbelt error: {msg}"))
        }
        sandboxr::SandboxError::Windows(msg) => {
            SandboxError::Seccomp(format!("windows sandbox error: {msg}"))
        }
    }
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

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_report_maps_to_sandboxr_report() {
        let local = crate::apply::SandboxReport {
            backend: crate::backend::SandboxBackendKind::Linux,
            degraded: false,
            stages_applied: vec!["unshare_namespaces", "install_seccomp"],
            landlock_status: Some(LandlockStatus::FullyEnforced),
            seccomp_instructions: 42,
        };
        let mapped = linux_report_to_sandboxr(&local);
        assert_eq!(mapped.os, std::env::consts::OS);
        assert_eq!(mapped.backend, "linux");
        assert_eq!(mapped.landlock_abi, Some(5));
        assert!(mapped.seccomp_enforced);
        assert!(mapped.namespaces_enforced);
        assert!(!mapped.seatbelt_enforced);
        assert!(!mapped.appcontainer_enforced);
        assert!(mapped.is_enforced());
    }

    #[test]
    fn apply_cross_os_sandbox_rejects_insecure_profile() {
        let insecure = SandboxProfile {
            deny_unix_sockets: false,
            ..SandboxProfile::default()
        };
        assert!(apply_cross_os_sandbox(&insecure).is_err());
    }

    #[test]
    fn validate_profile_invariants_rejects_invalid_profiles() {
        let allow_unix = SandboxProfile {
            deny_unix_sockets: false,
            ..SandboxProfile::default()
        };
        assert!(validate_profile_invariants(&allow_unix).is_err());
        assert!(generate_seatbelt_profile(&allow_unix).is_err());

        let mut zero_heap = SandboxProfile::default();
        zero_heap.limits.max_heap_mib = 0;
        assert!(validate_profile_invariants(&zero_heap).is_err());
        assert!(generate_seatbelt_profile(&zero_heap).is_err());

        let mut low_fds = SandboxProfile::default();
        low_fds.limits.max_open_fds = 1;
        assert!(validate_profile_invariants(&low_fds).is_err());
        assert!(generate_seatbelt_profile(&low_fds).is_err());
    }
}
