//! Hit-testing and click dispatch for painted toolbar/sidebar controls, popovers, and dialogs.

mod actions;
mod modal_confirm;
mod rects;

#[allow(unused_imports)]
pub use actions::PopoverAction;
pub(crate) use actions::{
    ChromeControlOutcome, apply_chrome_control_click, apply_modal_dialog_left_click,
    apply_popover_left_click, dispatch_dynamic_popover_target, dispatch_popover_action,
};
pub(crate) use modal_confirm::apply_modal_dialog_confirm;
pub use rects::{
    ModalDialogHit, ShellControlHit, active_popover_rect_for_state, hit_test_shell_control,
    omnibox_pill_rect, toolbar_control_rects,
};
pub(crate) use rects::{POPOVER_HEADER_H_PX, POPOVER_PAD_PX, POPOVER_ROW_H_PX, POPOVER_SEP_H_PX};
#[allow(unused_imports)]
pub use rects::{ToolbarControlRects, hit_test_modal_dialog, popover_anchor_for_id};
