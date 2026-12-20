//! Optional out-of-process cross-OS desktop shell (`winit` + `wgpu` + `accesskit`)
//! for `axp-browser`.

mod a11y;
mod app;
mod chrome;
mod chrome_font;
mod chrome_paint;
mod control;
mod error;
mod gpu;
mod model;
mod sideband_bridge;

pub use a11y::{build_chrome_a11y_tree, pane_node_id, tab_node_id};
pub use app::{ShellApp, ShellLaunchConfig, run_desktop_shell};
pub use chrome::{
    ChromeHitTarget, ChromeLayout, PixelRect, compute_chrome_layout, hit_test_chrome,
};
pub use chrome_paint::render_browser_frame;
pub use control::{
    ControlPrivilege, MAX_CONTROL_FRAME_BYTES, ShellControlAuth, ShellControlCommand,
    ShellControlRequest, ShellControlResponse, decode_control_frame, decode_control_request,
    decode_control_response, encode_control_frame, encode_control_request, encode_control_response,
};
pub use error::ShellError;
pub use gpu::{
    COPY_BYTES_PER_ROW_ALIGNMENT, GpuCompositor, PackedDamageUpload, align_bytes_per_row,
    clamp_damage_rect, pack_damage_subrect,
};
pub use model::{
    CommandPalette, DevToolsState, DevToolsTab, FindBarState, GlanceModal, OmniboxState,
    PaletteEntry, PaneRect, ProfileContainer, ProfileMeta, ShellState, SidebarMode, SplitAxis,
    SplitNode, TabItem, ThemeMode, Workspace,
};
pub use sideband_bridge::{ShellUserEvent, SidebandBridgeHandle};
