//! Native AXP v1.0 Unix-socket server, in-process `browser.*` provider, and state views.

mod approved_uploads;
mod devtools_cache;
mod domain_revs;
mod frame_scope;
mod options;
mod persistent_store;
pub(crate) mod provider;
mod refs;
#[cfg(target_os = "linux")]
mod sideband_loop;
pub(crate) mod state;
pub(crate) mod state_provider;
mod state_snapshots;
mod state_tabs;
mod subsystem_hooks;
mod subsystems;
#[cfg(feature = "sync")]
mod sync_live;
pub(crate) mod tab_history;
mod tab_snapshot;
mod transport;
mod ui_menu;
pub(crate) mod ui_state;

pub use options::{
    BrowserServerOptions, CapturePermitGate, CapturePermitToken, ChromeFrameRenderRequest,
    ChromeFrameRenderer,
};
pub use provider::{
    BROWSER_CAPABILITIES, M1_BROWSER_CAPABILITIES, build_browser_provider,
    detect_challenge_interstitial, detect_challenge_interstitial_multi,
    dispatch_browser_capability,
};
pub use refs::{decode_hex_opaque_ref, encode_hex, mint_surface_token, validate_profile_id};
#[cfg(target_os = "linux")]
pub use sideband_loop::{
    DEFAULT_SIDEBAND_CAPTURE_HEIGHT, DEFAULT_SIDEBAND_CAPTURE_WIDTH, run_sideband_accept_loop,
};
pub use state::{BrowserServerState, TabRecord};
pub use state_provider::BrowserStateProvider;
pub use subsystem_hooks::NavigationPlan;
pub use subsystems::HostSubsystems;
#[cfg(feature = "sync")]
pub use sync_live::{LiveSyncEngine, SyncStatus};
pub use tab_snapshot::TabSnapshot;
pub use transport::{
    MCP_DEFAULT_BROWSER_CAPABILITIES, build_browser_app_state,
    build_browser_app_state_and_state_with_options, build_browser_app_state_with_options,
    build_browser_runtime, build_browser_runtime_with_options,
};
#[cfg(unix)]
pub use transport::{serve_browser_unix, serve_browser_unix_with_shutdown};
pub use ui_state::ui_sensitive_rects_to_present;
