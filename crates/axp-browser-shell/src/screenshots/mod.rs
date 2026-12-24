//! Dual-theme showcase screenshot specification, rendering, and invariant checks.

mod render;
mod scenes;
mod spec;

pub use render::{render_shot, render_shot_scaled, verify_dual_theme_pair};
pub use scenes::showcase_shots;
pub use spec::{FixtureKind, RenderedShot, ShotMetrics, ShowcaseShot};
