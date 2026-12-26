//! Keyboard shortcut, profile switcher, chrome click, and smooth wheel helpers for [`crate::ShellApp`].

mod pointer_wheel;
mod shortcuts;

pub(crate) use pointer_wheel::{
    ContextMenuPointerOutcome, apply_chrome_left_click_with_layout, apply_chrome_wheel,
    apply_context_menu_pointer, apply_find_bar_key, apply_home_search_pointer_click,
    apply_internal_editor_key, apply_omnibox_pointer_click, apply_profile_switcher_key,
    home_search_byte_index_at_x, next_omnibox_click_count, omnibox_byte_index_at_x,
    save_page_dialog_request, translate_page_key, try_handle_csd_press,
};
pub(crate) use shortcuts::{
    PrimaryShortcutOutcome, apply_command_palette_key, apply_context_menu_key,
    apply_escape_dismiss, apply_modal_dialog_key, apply_popover_key, apply_primary_shortcut,
    is_new_window_shortcut,
};
pub use shortcuts::{is_primary_accel, is_primary_accel_for_os};
