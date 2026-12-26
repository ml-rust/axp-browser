//! Cross-OS `winit` application handler and coalesced event-loop launcher for the desktop shell.

mod handler;
mod lifecycle;
mod overlay_click;
mod pointer;

pub use crate::app_windows::ShellLaunchConfig;
pub use handler::{ShellApp, run_desktop_shell};
