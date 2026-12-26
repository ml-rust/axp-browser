//! Interactive `browsr://` pages rendered with `vello_cpu`.

mod actions;
mod actions_control;
mod agent_pages;
mod diagnostics_pages;
mod extra_settings;
mod home_page;
mod library_controls;
mod library_data;
mod library_pages;
mod manager_ui;
mod managers;
mod onboarding;
mod pending;
mod render;
mod routes;
mod settings_pages;
mod settings_specs;
mod sync_settings;
mod sync_settings_paint;
mod widgets;

pub use actions::{
    InternalHitTarget, apply_internal_action, dispatch_internal_action, handle_internal_key,
    hit_test_internal_page, is_internal_url,
};
#[allow(unused_imports)]
pub use actions::{build_internal_page_hits, control_command_for_internal_target};
pub(crate) use actions::{open_or_focus_settings, toggle_theme_mode};
pub use extra_settings::DesktopExtraSettings;
pub(crate) use extra_settings::{
    apply_settings_entries, parse_extensions_snapshot, reconcile_extra_settings,
};
pub(crate) use home_page::{HOME_SEARCH_FONT_PX, home_search_pill_rect, home_search_text_origin_x};
pub use library_pages::{
    LIBRARY_ROUTES, LibraryRow, VirtualSlice, build_library_rows, compute_virtual_slice,
};
pub use onboarding::{ONBOARDING_ROUTES, OnboardingState, OnboardingStepSpec, onboarding_step};
#[allow(unused_imports)]
pub use pending::{InternalActionOutcome, PendingCommand};
pub use pending::{SettingsWriteRequest, enqueue_settings_write, install_settings_writer};
pub(crate) use render::{emit_internal_page_to_gpu_scene, render_internal_page_with_interaction};
pub use settings_specs::{
    SETTINGS_ROUTES, SettingControl, SettingsSectionSpec, apply_settings_change,
    settings_section_spec,
};
pub use sync_settings::{
    SYNC_SETTINGS_URL, SettingsSection, SyncBackendOption, SyncSettingsUiState,
};
