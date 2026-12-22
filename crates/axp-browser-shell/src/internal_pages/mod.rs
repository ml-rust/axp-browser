//! Interactive `browsr://` pages rendered with `vello_cpu`.

mod actions;
mod diagnostics_pages;
mod managers;
mod privacy_panel;
mod render;
mod sync_settings;
mod welcome;
mod widgets;

pub use actions::{
    InternalHitTarget, apply_internal_action, control_command_for_internal_target,
    handle_internal_key, hit_test_internal_page, is_internal_url,
};
pub(crate) use actions::{open_or_focus_settings, toggle_theme_mode};
pub(crate) use render::render_internal_page;
pub use sync_settings::{
    SYNC_SETTINGS_URL, SettingsSection, SyncBackendOption, SyncSettingsUiState,
};
