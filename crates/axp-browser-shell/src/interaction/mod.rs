//! Interactive hover, press, focus, spring physics, revisioned hit map, and cursor state.

mod hit_map;
mod springs;
mod state;

pub use hit_map::{
    FrameHitEntry, FrameHitMap, FrameHitTarget, InternalHitKind, InternalPageHit,
    tab_close_button_rect,
};
pub use springs::{SmoothScrollState, Spring, SpringAnimator};
pub use state::{PendingFileDialogKind, UiInteractionState};
