//! Strict Linux renderer isolation profile for `axp-browser`.
//!
//! Enforces the exact kernel setup order required before untrusted web content
//! executes inside a renderer process.

mod apply;
mod error;
mod landlock;
mod profile;
#[cfg(target_os = "linux")]
mod seccomp;

pub use apply::{
    SandboxApplyOptions, SandboxReport, apply_renderer_sandbox, parse_proc_status_threads,
};
pub use error::SandboxError;
pub use landlock::{LandlockStatus, apply_empty_landlock_ruleset};
pub use profile::{
    DEFAULT_MAX_OPEN_FDS, KERNEL_SETUP_ORDER, RendererLimits, SandboxProfile, SandboxStage,
};
#[cfg(target_os = "linux")]
pub use seccomp::{build_renderer_seccomp_filter, install_seccomp_filter};
