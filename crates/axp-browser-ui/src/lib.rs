//! Window-independent UI layout, unified control tree, command dispatch,
//! input events, and AccessKit projection for `axp-browser`.

mod accessibility;
mod commands;
mod controls;
mod error;
mod input;
mod layout;
mod layout_types;
mod reconcile;

pub use accessibility::{build_accesskit_tree, node_id_from_opaque};
pub use commands::{
    ActorOrigin, CommandDispatcher, CommandOutcome, UiCommand, UiCommandHandler, UiState,
};
pub use controls::{
    ControlLayer, ControlNode, ControlNodeAction, ControlRegistry, ControlSurface,
    UiSensitiveReason, UiSensitiveRect, build_chrome_control_tree, command_for_hit,
    opaque_control_id,
};
pub use error::UiError;
pub use input::{
    ImePhase, UiInputEvent, UiKeyEvent, UiModifiers, UiPointerButton, UiPointerEvent, UiScrollUnit,
    route_pointer_hit,
};
pub use layout::{CANVAS_INSET_PX, compute_chrome_layout, hit_test_chrome};
pub use layout_types::{
    ChromeHitTarget, ChromeLayout, DevToolsTab, LayoutInput, PixelRect, ProfileRowInput,
    SidebarMode, TabLayoutItem,
};
pub use reconcile::{
    DiscrepancyKind, InventoryDiscrepancy, InventoryReconciliationReport,
    reconcile_chrome_inventories,
};
