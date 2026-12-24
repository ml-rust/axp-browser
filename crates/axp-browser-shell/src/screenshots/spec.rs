//! Data types describing showcase screenshot scenes, metrics, and rendered outputs.

use crate::interaction::UiInteractionState;
use crate::model::{ShellState, ThemeMode};
use crate::shell::layout::ShellLayout;

/// Content fixture rendered into the active web viewport by the screenshot generator.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FixtureKind {
    /// Internal `browsr://` page or blank viewport; no external HTML fixture required.
    None,
    /// Single flagship editorial HTML+CSS document filling `layout.content`.
    HeroEditorial,
    /// Two-pane split workspace HTML+CSS documents pre-composited into `layout.content`.
    SplitWorkspace,
}

/// Declarative definition of a dual-theme showcase screenshot scene.
#[derive(Debug, Clone, Copy)]
pub struct ShowcaseShot {
    /// Stable filesystem slug (e.g. `"workspace-hero"`).
    pub slug: &'static str,
    /// Human-readable title recorded in the screenshot manifest.
    pub title: &'static str,
    /// Accessibility alt text describing the rendered scene.
    pub alt: &'static str,
    /// External web content fixture required for this scene, if any.
    pub fixture: FixtureKind,
    /// Minimum fraction of total window area that must belong to `layout.content`.
    pub min_viewport_area_ratio: f64,
    /// Minimum fraction of unoccluded web-pane pixels that must match the fixture buffer.
    pub min_web_pane_fidelity: f64,
    /// Whether sensitive chrome controls must be masked and verified at `0x181818FF`.
    pub audit_redaction: bool,
    /// Pure builder producing a deterministic `(ShellState, UiInteractionState)` for `theme`.
    pub builder: fn(ThemeMode) -> (ShellState, UiInteractionState),
}

/// Measured layout, luminance, and redaction metrics for a rendered showcase shot.
#[derive(Debug, Clone, PartialEq)]
pub struct ShotMetrics {
    /// Height in pixels of the chrome stack above `layout.content`.
    pub top_bar_px: u32,
    /// Width in pixels of the visible vertical sidebar (`0` when hidden).
    pub sidebar_px: u32,
    /// Fraction of window pixels covered by `layout.content`.
    pub viewport_area_ratio: f64,
    /// Mean Rec. 709 luminance (`0.0..=255.0`) of outer chrome pixels outside `layout.content`.
    pub mean_chrome_luma: f64,
    /// Number of sensitive control regions masked with `[0x18, 0x18, 0x18, 0xFF]`.
    pub redacted_regions: usize,
}

/// Completed screenshot artifact containing encoded PNG, raw RGBA8 pixels, and metrics.
#[derive(Debug, Clone)]
pub struct RenderedShot {
    /// Encoded PNG bytes produced by `axp_browser_present::encode_rgba_png`.
    pub png: Vec<u8>,
    /// Unencoded packed RGBA8 pixels (`width * height * 4`).
    pub rgba: Vec<u8>,
    /// Output frame width in pixels.
    pub width: u32,
    /// Output frame height in pixels.
    pub height: u32,
    /// Measured layout, luminance, and redaction invariants.
    pub metrics: ShotMetrics,
    /// Computed chrome and pane layout geometry for this frame.
    pub layout: ShellLayout,
}
