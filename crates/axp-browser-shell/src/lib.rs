//! Optional out-of-process cross-OS desktop shell (`winit` + `wgpu` + `accesskit`)
//! for `axp-browser`.

mod a11y;
mod app;
mod control;
mod error;
mod gpu;
mod model;

pub use a11y::{build_chrome_a11y_tree, pane_node_id, tab_node_id};
pub use app::{ShellApp, ShellLaunchConfig, run_desktop_shell};
pub use control::{
    ControlPrivilege, MAX_CONTROL_FRAME_BYTES, ShellControlAuth, ShellControlCommand,
    decode_control_frame, encode_control_frame,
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
