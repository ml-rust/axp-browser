//! Native AXP v1.0 Unix-socket server, in-process `browser.*` provider, and state views.

mod approved_uploads;
mod frame_scope;
mod options;
mod provider;
mod state;
mod state_provider;
mod subsystem_hooks;
mod subsystems;
mod tab_history;
mod transport;

pub use options::BrowserServerOptions;
pub use provider::{BROWSER_CAPABILITIES, M1_BROWSER_CAPABILITIES, build_browser_provider};
pub use state::{
    BrowserServerState, TabRecord, TabSnapshot, decode_hex_opaque_ref, encode_hex,
    mint_surface_token, validate_profile_id,
};
pub use state_provider::BrowserStateProvider;
pub use subsystem_hooks::NavigationPlan;
pub use subsystems::HostSubsystems;
pub use transport::{
    MCP_DEFAULT_BROWSER_CAPABILITIES, build_browser_app_state,
    build_browser_app_state_with_options, build_browser_runtime,
    build_browser_runtime_with_options, serve_browser_unix, serve_browser_unix_with_shutdown,
};
