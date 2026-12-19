//! Core CSS style value types and `ComputedStyle` record.

use std::collections::HashMap;

/// CSS `display` keyword supported by the core layout engine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Display {
    /// Element and subtree are excluded from layout, projection, and hit testing.
    None,
    /// Block-level container.
    Block,
    /// Inline-level box or text run.
    Inline,
    /// Single-axis horizontal flex container.
    Flex,
    /// Table wrapper container.
    Table,
    /// Horizontal table row container.
    TableRow,
    /// Table cell container.
    TableCell,
}

/// CSS `visibility` keyword.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Visibility {
    /// Box is painted and eligible for hit testing and projection.
    Visible,
    /// Box occupies layout space but is omitted from painting, hit testing, and projection.
    Hidden,
}

/// CSS `position` scheme.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Position {
    /// Normal document flow.
    Static,
    /// Offset relative to normal flow position.
    Relative,
    /// Positioned relative to the containing block.
    Absolute,
    /// Positioned relative to the viewport.
    Fixed,
    /// Clamped to the viewport top edge while scrolling.
    Sticky,
}

/// CSS length value for box dimensions and offsets.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Length {
    /// Automatic sizing or offset.
    Auto,
    /// Length in CSS pixels.
    Px(f32),
    /// Percentage relative to the containing block dimension (`0.0..=100.0`).
    Percent(f32),
}

/// Four-sided box edge lengths in CSS pixels.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct BoxEdges {
    /// Top edge in CSS pixels.
    pub top: f32,
    /// Right edge in CSS pixels.
    pub right: f32,
    /// Bottom edge in CSS pixels.
    pub bottom: f32,
    /// Left edge in CSS pixels.
    pub left: f32,
}

/// Straight RGBA8 color.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Color {
    /// Red channel (`0..=255`).
    pub r: u8,
    /// Green channel (`0..=255`).
    pub g: u8,
    /// Blue channel (`0..=255`).
    pub b: u8,
    /// Alpha channel (`0..=255`).
    pub a: u8,
}

/// Computed style properties attached to a DOM node slot.
#[derive(Debug, Clone, PartialEq)]
pub struct ComputedStyle {
    /// Box generation type.
    pub display: Display,
    /// Inherited visibility state.
    pub visibility: Visibility,
    /// Opacity multiplier clamped to `0.0..=1.0`.
    pub opacity: f32,
    /// Positioning scheme.
    pub position: Position,
    /// Explicit `z-index` integer, or `None` for `auto`.
    pub z_index: Option<i32>,
    /// Inherited `pointer-events: none` flag.
    pub pointer_events_none: bool,
    /// Whether `overflow` clips descendants to the box bounds.
    pub overflow_hidden: bool,
    /// Preferred box width.
    pub width: Length,
    /// Preferred box height.
    pub height: Length,
    /// Top positioning offset.
    pub top: Length,
    /// Left positioning offset.
    pub left: Length,
    /// Outer margin edges.
    pub margin: BoxEdges,
    /// Inner padding edges.
    pub padding: BoxEdges,
    /// Optional background fill color.
    pub background: Option<Color>,
    /// Optional border stroke color.
    pub border_color: Option<Color>,
    /// Uniform border stroke width in CSS pixels.
    pub border_width: f32,
    /// Inherited `-webkit-text-security` flag marking masked sensitive input text.
    pub webkit_text_security: bool,
    /// Whether `isolation: isolate` creates a stacking context.
    pub isolation_isolate: bool,
    /// Whether a non-`none` `transform` creates a stacking context.
    pub has_transform: bool,
    /// Whether a non-`none` `filter` creates a stacking context.
    pub has_filter: bool,
    /// Whether a non-`none` `clip-path` creates a stacking context.
    pub has_clip_path: bool,
    /// Whether `contain: paint` (or `strict`/`content`) creates a stacking context.
    pub contain_paint: bool,
}

impl Default for ComputedStyle {
    fn default() -> Self {
        Self {
            display: Display::Block,
            visibility: Visibility::Visible,
            opacity: 1.0,
            position: Position::Static,
            z_index: None,
            pointer_events_none: false,
            overflow_hidden: false,
            width: Length::Auto,
            height: Length::Auto,
            top: Length::Auto,
            left: Length::Auto,
            margin: BoxEdges::default(),
            padding: BoxEdges::default(),
            background: None,
            border_color: None,
            border_width: 0.0,
            webkit_text_security: false,
            isolation_isolate: false,
            has_transform: false,
            has_filter: false,
            has_clip_path: false,
            contain_paint: false,
        }
    }
}

/// Map from `SlabDom` slot index to its resolved `ComputedStyle`.
pub type StyleMap = HashMap<u32, ComputedStyle>;

#[derive(Debug, Clone, Copy, Default)]
pub(super) struct InheritedFlags {
    pub(super) visibility_set: bool,
    pub(super) pointer_events_set: bool,
    pub(super) text_security_set: bool,
}

#[derive(Debug, Clone, Default)]
pub(super) struct AttrSelector {
    pub(super) name: String,
    pub(super) value: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub(super) struct CompoundSelector {
    pub(super) tag: Option<String>,
    pub(super) id: Option<String>,
    pub(super) classes: Vec<String>,
    pub(super) attrs: Vec<AttrSelector>,
    pub(super) never_match: bool,
}

#[derive(Debug, Clone)]
pub(super) struct Selector {
    /// Ancestor-to-target compound sequence separated by descendant combinators.
    pub(super) compounds: Vec<CompoundSelector>,
    pub(super) specificity: (u32, u32, u32),
}

#[derive(Debug, Clone)]
pub(super) struct Declaration {
    pub(super) property: String,
    pub(super) value: String,
    pub(super) important: bool,
}

#[derive(Debug, Clone)]
pub(super) struct StyleRule {
    pub(super) selector: Selector,
    pub(super) declarations: Vec<Declaration>,
    pub(super) order: usize,
}
