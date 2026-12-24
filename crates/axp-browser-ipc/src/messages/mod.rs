//! `rkyv` + `bytecheck` wire command, patch, and reply types shared between
//! `axp-browser-host` and sandboxed renderers.

mod host;
mod renderer;
#[cfg(test)]
mod tests;

pub use host::*;
pub use renderer::*;
