//! In-process AXP `browser.*` provider registering all `M1` and `M2b` capabilities.

mod action_parse;
mod advanced;
mod advanced_schemas;
mod batch;
pub(crate) mod capture;
mod challenge;
pub(crate) mod control_transfer;
mod cookies;
#[cfg(any())] // QUARANTINED Phase B1: disconnected from authoritative browser state
mod daily;
#[cfg(any())] // QUARANTINED Phase B1: disconnected from authoritative browser state
mod daily_wave2;
#[cfg(any())] // QUARANTINED Phase B1: disconnected from authoritative browser state
mod daily_wave2b;
#[cfg(any())] // QUARANTINED Phase B1: disconnected from authoritative browser state
mod daily_wave3a;
#[cfg(any())] // QUARANTINED Phase B1: disconnected from authoritative browser state
mod daily_wave3b;
#[cfg(any())] // QUARANTINED Phase B1: disconnected from authoritative browser state
mod daily_wave4a;
#[cfg(any())] // QUARANTINED Phase B1: disconnected from authoritative browser state
mod daily_wave4b;
#[cfg(any())] // QUARANTINED Phase B1: disconnected from authoritative browser state
mod daily_wave5a;
#[cfg(any())] // QUARANTINED Phase B1: disconnected from authoritative browser state
mod daily_wave5b;
mod dispatch;
mod fill_secret;
pub(crate) mod handlers;
pub(crate) mod mutation_safety;
pub(crate) mod nav_tabs;
pub(crate) mod observe_cache;
pub(crate) mod open_close;
mod priority1;
mod priority1_schemas;
pub(crate) mod query;
mod schemas;
mod ui;
mod ui_schemas;
pub(crate) mod undo;
mod wave7_domains;
mod wave8_domains;

pub use challenge::{detect_challenge_interstitial, detect_challenge_interstitial_multi};
pub use dispatch::dispatch_browser_capability;
pub use schemas::{BROWSER_CAPABILITIES, M1_BROWSER_CAPABILITIES, build_browser_provider};
