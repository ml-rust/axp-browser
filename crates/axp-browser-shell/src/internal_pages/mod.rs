//! Interactive `browsr://welcome` and `browsr://settings` pages rendered with `vello_cpu`.

mod actions;
mod render;
mod welcome;
mod widgets;

pub use actions::{
    InternalHitTarget, apply_internal_action, handle_internal_key, hit_test_internal_page,
    is_internal_url,
};
pub(crate) use actions::{open_or_focus_settings, toggle_theme_mode};
pub(crate) use render::render_internal_page;
