//! Strict Linux renderer isolation profile for `axp-browser`.
//!
//! Enforces the exact kernel setup order required before untrusted web content
//! executes inside a renderer process.

mod error;
mod profile;

pub use error::SandboxError;
pub use profile::{
    DEFAULT_MAX_OPEN_FDS, KERNEL_SETUP_ORDER, RendererLimits, SandboxProfile, SandboxStage,
};
