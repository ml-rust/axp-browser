//! Crisp `24x24` Lucide stroke vector icons and gradient Browsr brand mark.

mod brand;
mod icon_enum;
mod paths_core;
mod paths_nav;

pub(crate) use brand::{
    build_browsr_window_icon, draw_browsr_logo, rasterize_browsr_logo_premul_rgba,
};
pub use icon_enum::UiIcon;
pub(crate) use icon_enum::{draw_icon, icon_path};
