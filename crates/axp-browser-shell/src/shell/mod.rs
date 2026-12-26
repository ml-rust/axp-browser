//! Browser shell UI layout, vector painting, text rasterization, icons, and overlays.

pub(crate) mod control_hit;
pub(crate) mod devtools_console;
pub(crate) mod devtools_emulation;
pub(crate) mod devtools_emulation_content;
pub(crate) mod devtools_network;
pub(crate) mod devtools_network_detail;
pub(crate) mod devtools_paint;
pub(crate) mod devtools_perf;
pub(crate) mod devtools_perf_summary;
pub(crate) mod devtools_sources_perf;
pub(crate) mod devtools_storage_axp;
pub(crate) mod devtools_styles;
pub(crate) mod find_bar;
pub(crate) mod font_bitmap;
pub(crate) mod font_vector;
pub mod glyph_atlas;
pub mod icons;
pub mod layout;
pub(crate) mod overlays;
pub(crate) mod overlays_extra;
pub mod paint;
pub mod permissions;
pub(crate) mod sidebar;
pub(crate) mod tabs;
pub(crate) mod toolbar;
pub(crate) mod vector;

pub use glyph_atlas::{
    CachedGlyph, GlyphAtlas, GlyphKey, MAX_GLYPH_ATLAS_ENTRIES, OrloFontRole, TextRenderAudit,
    apply_horizontal_fade_mask,
};
pub use icons::UiIcon;
pub use layout::{PixelRect, ShellHitTarget, ShellLayout, compute_shell_layout, hit_test_shell};
pub use paint::{
    render_browser_chrome_only_scaled, render_browser_frame, render_browser_frame_scaled,
    render_browser_frame_with_interaction,
};
pub use permissions::{
    MAX_PENDING_PERMISSIONS_PER_TAB, PERMISSION_ALLOW_GUARD_MS, PendingPermissionPrompt,
    PermissionQueue, StoredPermissionRow, monotonic_now_ms,
};
