//! Interactive `browsr://` pages rendered with `vello_cpu`.

mod actions;
mod actions_control;
mod agent_pages;
mod diagnostics_pages;
mod home_page;
mod library_data;
mod library_pages;
mod manager_ui;
mod managers;
mod onboarding;
mod render;
mod settings_pages;
mod settings_specs;
mod sync_settings;
mod sync_settings_paint;
mod widgets;

pub use actions::{
    InternalHitTarget, apply_internal_action, control_command_for_internal_target,
    handle_internal_key, hit_test_internal_page, is_internal_url,
};
pub(crate) use actions::{open_or_focus_settings, toggle_theme_mode};
pub use library_pages::{
    LIBRARY_ROUTES, LibraryRow, VirtualSlice, build_library_rows, compute_virtual_slice,
};
pub use onboarding::{ONBOARDING_ROUTES, OnboardingState, OnboardingStepSpec, onboarding_step};
pub(crate) use render::render_internal_page;
pub use settings_specs::{
    SETTINGS_ROUTES, SettingControl, SettingsSectionSpec, apply_settings_change,
    settings_section_spec,
};
pub use sync_settings::{
    SYNC_SETTINGS_URL, SettingsSection, SyncBackendOption, SyncSettingsUiState,
};
