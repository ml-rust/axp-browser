//! Dual-theme showcase screenshot specification, rendering, and invariant checks.

mod render;
mod scenes;
mod scenes_devtools;
mod scenes_extended;
mod scenes_surfaces;
mod spec;

pub use render::{render_shot, render_shot_scaled, verify_dual_theme_pair};
pub use scenes::showcase_shots;
pub use scenes_extended::extended_page_shots;
pub use spec::{FixtureKind, RenderedShot, ShotMetrics, ShowcaseShot};
