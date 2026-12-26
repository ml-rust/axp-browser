//! Strict Linux renderer isolation profile for `axp-browser`.
//!
//! Enforces the exact kernel setup order required before untrusted web content
//! executes inside a renderer process.

mod apply;
mod backend;
mod error;
mod landlock;
mod profile;
mod sandboxr_bridge;
#[cfg(target_os = "linux")]
mod seccomp;
#[cfg(target_os = "windows")]
mod windows_apply;

pub use apply::{
    SandboxApplyOptions, SandboxReport, apply_landlock_policy, apply_renderer_sandbox,
    configure_process_allocator, parse_proc_status_threads, probe_sandbox_report,
    sandbox_enforcement_tier,
};
#[cfg(target_os = "linux")]
pub use backend::LinuxSandboxBackend;
#[cfg(not(target_os = "linux"))]
pub use backend::UnsupportedSandboxBackend;
pub use backend::{SandboxBackend, SandboxBackendKind, default_sandbox_backend};
pub use error::SandboxError;
pub use landlock::{LandlockStatus, apply_empty_landlock_ruleset};
pub use profile::{
    DEFAULT_MAX_OPEN_FDS, KERNEL_SETUP_ORDER, RendererLimits, SandboxProfile, SandboxStage,
};
pub use sandboxr_bridge::{
    apply_cross_os_sandbox, build_sandboxr_policy, build_windows_sandbox_config,
    generate_seatbelt_profile, probe_cross_os_sandbox,
};
#[cfg(target_os = "linux")]
pub use seccomp::{build_renderer_seccomp_filter, install_seccomp_filter};
#[cfg(target_os = "windows")]
pub use windows_apply::{WindowsJobGuard, apply_windows_job_object_to_process};
