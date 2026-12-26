//! Minimal macOS `NSAppleEventManager` URL handler shim for `axp-browser`.
//!
//! Registers an AppleEvent `kInternetEventClass` / `kAEGetURL` handler without
//! replacing `winit`'s `NSApplicationDelegate`. On non-macOS targets, the
//! installer is a documented no-op.

mod handler;

pub use handler::install_open_url_handler;
