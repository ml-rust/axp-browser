//! Core CSS style value types and `ComputedStyle` record.

use std::collections::HashMap;

use super::selector::Selector;

/// CSS `display` keyword supported by the core layout engine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Display {
    /// Element and subtree are excluded from layout, projection, and hit testing.
    None,
    /// Block-level container.
    Block,
    /// Inline-level box or text run.
    Inline,
    /// Single-axis flex container.
    Flex,
    /// Two-dimensional CSS Grid container.
    Grid,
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

/// Maximum number of explicit CSS Grid tracks retained per axis.
pub const MAX_GRID_TRACKS: usize = 32;

/// CSS `flex-direction` keyword.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum FlexDirection {
    /// Items flow left to right.
    #[default]
    Row,
    /// Items flow top to bottom.
    Column,
    /// Items flow right to left.
    RowReverse,
    /// Items flow bottom to top.
    ColumnReverse,
}

/// CSS `flex-wrap` keyword.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum FlexWrap {
    /// Keep all flex items on a single line.
    #[default]
    NoWrap,
    /// Allow flex items to wrap onto multiple lines.
    Wrap,
}

/// CSS `justify-content` keyword.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum JustifyContent {
    /// Pack items toward the start of the main axis.
    #[default]
    FlexStart,
    /// Center items along the main axis.
    Center,
    /// Pack items toward the end of the main axis.
    FlexEnd,
    /// Distribute extra space evenly between items.
    SpaceBetween,
    /// Distribute extra space around items with half-size outer margins.
    SpaceAround,
    /// Distribute extra space equally between and around items.
    SpaceEvenly,
}

/// CSS `align-items` keyword.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum AlignItems {
    /// Stretch items to fill the cross axis.
    #[default]
    Stretch,
    /// Align items to the start of the cross axis.
    FlexStart,
    /// Center items along the cross axis.
    Center,
    /// Align items to the end of the cross axis.
    FlexEnd,
}

/// Single explicit CSS Grid track sizing function.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum GridTrack {
    /// Fixed track size in CSS pixels.
    Px(f32),
    /// Flexible fraction of remaining free space.
    Fr(f32),
    /// Content-based automatic track size.
    Auto,
}

/// CSS Grid line placement token (`auto`, integer line, or `span N`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum GridLine {
    /// Automatic placement.
    #[default]
    Auto,
    /// Explicit 1-based (or negative) grid line index.
    Line(i16),
    /// Span across `N` grid tracks.
    Span(u16),
}

/// Start and end line placements for a grid item along one axis.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct GridPlacement {
    /// Starting grid line or span.
    pub start: GridLine,
    /// Ending grid line or span.
    pub end: GridLine,
}

/// Boxed explicit CSS Grid track lists attached lazily to [`ComputedStyle`].
#[derive(Debug, Clone, Default, PartialEq)]
pub struct GridTracks {
    /// Explicit CSS Grid column track definitions (capped at `MAX_GRID_TRACKS`).
    pub columns: Vec<GridTrack>,
    /// Explicit CSS Grid row track definitions (capped at `MAX_GRID_TRACKS`).
    pub rows: Vec<GridTrack>,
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
    /// Minimum box width constraint.
    pub min_width: Length,
    /// Maximum box width constraint.
    pub max_width: Length,
    /// Minimum box height constraint.
    pub min_height: Length,
    /// Maximum box height constraint.
    pub max_height: Length,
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
    /// Inherited text foreground color.
    pub color: Option<Color>,
    /// Optional border stroke color.
    pub border_color: Option<Color>,
    /// Uniform border stroke width in CSS pixels.
    pub border_width: f32,
    /// Uniform border corner radius in CSS pixels.
    pub border_radius: f32,
    /// Inherited font size in CSS pixels (default `16.0`).
    pub font_size: f32,
    /// Inherited primary font family name, or `None` for the default face.
    pub font_family: Option<String>,
    /// Inherited CSS font weight (`100..=900`, default `400`).
    pub font_weight: u16,
    /// Inherited italic/oblique font style flag (default `false`).
    pub font_italic: bool,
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
    /// Main-axis direction for flex containers.
    pub flex_direction: FlexDirection,
    /// Line-wrapping mode for flex containers.
    pub flex_wrap: FlexWrap,
    /// Main-axis distribution for flex and grid containers.
    pub justify_content: JustifyContent,
    /// Cross-axis alignment for flex and grid containers.
    pub align_items: AlignItems,
    /// Flex item grow factor (default `0.0`).
    pub flex_grow: f32,
    /// Flex item shrink factor (default `1.0`).
    pub flex_shrink: f32,
    /// Shorthand gap between flex/grid tracks in CSS pixels.
    pub gap: f32,
    /// Row gap between flex/grid rows in CSS pixels.
    pub row_gap: f32,
    /// Column gap between flex/grid columns in CSS pixels.
    pub column_gap: f32,
    /// Optional boxed explicit CSS Grid column and row track definitions.
    pub grid_tracks: Option<Box<GridTracks>>,
    /// CSS Grid item column placement (`grid-column`).
    pub grid_column: GridPlacement,
    /// CSS Grid item row placement (`grid-row`).
    pub grid_row: GridPlacement,
}

impl ComputedStyle {
    /// Return explicit CSS Grid column tracks, or an empty slice when unset.
    #[must_use]
    pub fn grid_template_columns(&self) -> &[GridTrack] {
        self.grid_tracks
            .as_deref()
            .map_or(&[], |tracks| tracks.columns.as_slice())
    }

    /// Return explicit CSS Grid row tracks, or an empty slice when unset.
    #[must_use]
    pub fn grid_template_rows(&self) -> &[GridTrack] {
        self.grid_tracks
            .as_deref()
            .map_or(&[], |tracks| tracks.rows.as_slice())
    }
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
            min_width: Length::Auto,
            max_width: Length::Auto,
            min_height: Length::Auto,
            max_height: Length::Auto,
            top: Length::Auto,
            left: Length::Auto,
            margin: BoxEdges::default(),
            padding: BoxEdges::default(),
            background: None,
            color: None,
            border_color: None,
            border_width: 0.0,
            border_radius: 0.0,
            font_size: 16.0,
            font_family: None,
            font_weight: 400,
            font_italic: false,
            webkit_text_security: false,
            isolation_isolate: false,
            has_transform: false,
            has_filter: false,
            has_clip_path: false,
            contain_paint: false,
            flex_direction: FlexDirection::Row,
            flex_wrap: FlexWrap::NoWrap,
            justify_content: JustifyContent::FlexStart,
            align_items: AlignItems::Stretch,
            flex_grow: 0.0,
            flex_shrink: 1.0,
            gap: 0.0,
            row_gap: 0.0,
            column_gap: 0.0,
            grid_tracks: None,
            grid_column: GridPlacement::default(),
            grid_row: GridPlacement::default(),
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
    pub(super) color_set: bool,
    pub(super) font_size_set: bool,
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
    pub(super) layer_rank: Option<usize>,
    pub(super) order: usize,
}
