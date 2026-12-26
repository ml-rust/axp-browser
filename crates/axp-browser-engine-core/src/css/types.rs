//! Core CSS style value types and `ComputedStyle` record.

use std::sync::Arc;

use super::at_rules_ext::{ContainerQuery, ScopeRule};
use super::keyframes::AnimationSpec;
pub use super::presentation::{Cursor, Float, TextTransform, WhiteSpace};
use super::selector::Selector;

/// CSS `display` keyword supported by the core layout engine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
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
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Visibility {
    /// Box is painted and eligible for hit testing and projection.
    Visible,
    /// Box occupies layout space but is omitted from painting, hit testing, and projection.
    Hidden,
}

/// CSS `position` scheme.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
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
    /// Percentage of the viewport width (`vw`, `svw`, `lvw`, `dvw`).
    Vw(f32),
    /// Percentage of the viewport height (`vh`, `svh`, `lvh`, `dvh`).
    Vh(f32),
    /// Percentage of the smaller viewport dimension (`vmin`, `svmin`, `lvmin`, `dvmin`).
    Vmin(f32),
    /// Percentage of the larger viewport dimension (`vmax`, `svmax`, `lvmax`, `dvmax`).
    Vmax(f32),
    /// Linear `calc()` expression combining a pixel offset and a percentage basis.
    Calc {
        /// Constant CSS pixel term.
        px: f32,
        /// Percentage term relative to the containing block (`0.0..=100.0`).
        pct: f32,
    },
}

impl Length {
    /// Resolve viewport-relative length units (`vw`, `vh`, `vmin`, `vmax`) into CSS pixels.
    #[must_use]
    pub fn resolve_viewport_px(self, viewport_w: f32, viewport_h: f32) -> Option<f32> {
        match self {
            Self::Vw(v) => Some(viewport_w * v / 100.0),
            Self::Vh(v) => Some(viewport_h * v / 100.0),
            Self::Vmin(v) => Some(viewport_w.min(viewport_h) * v / 100.0),
            Self::Vmax(v) => Some(viewport_w.max(viewport_h) * v / 100.0),
            _ => None,
        }
    }
}

/// Four-corner border radii in CSS pixels (`top-left`, `top-right`, `bottom-right`, `bottom-left`).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct BorderRadii {
    /// Top-left corner radius in CSS pixels.
    pub top_left: f32,
    /// Top-right corner radius in CSS pixels.
    pub top_right: f32,
    /// Bottom-right corner radius in CSS pixels.
    pub bottom_right: f32,
    /// Bottom-left corner radius in CSS pixels.
    pub bottom_left: f32,
}

impl BorderRadii {
    /// Create uniform corner radii.
    #[must_use]
    pub const fn uniform(radius: f32) -> Self {
        Self {
            top_left: radius,
            top_right: radius,
            bottom_right: radius,
            bottom_left: radius,
        }
    }

    /// Return the largest corner radius.
    #[must_use]
    pub fn max_radius(self) -> f32 {
        self.top_left
            .max(self.top_right)
            .max(self.bottom_right)
            .max(self.bottom_left)
    }

    /// Return `true` when all corner radii are effectively zero.
    #[must_use]
    pub fn is_zero(self) -> bool {
        self.max_radius() <= 0.01
    }
}

/// Outer CSS `box-shadow` descriptor.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BoxShadow {
    /// Horizontal shadow offset in CSS pixels.
    pub offset_x: f32,
    /// Vertical shadow offset in CSS pixels.
    pub offset_y: f32,
    /// Blur radius in CSS pixels (`>= 0.0`).
    pub blur: f32,
    /// Spread radius in CSS pixels.
    pub spread: f32,
    /// Shadow fill color.
    pub color: Color,
}

/// Single color stop inside a [`LinearGradient`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GradientStop {
    /// Stop color.
    pub color: Color,
    /// Normalized stop position along the gradient axis (`0.0..=1.0`).
    pub position: f32,
}

/// CSS `linear-gradient(...)` background descriptor.
#[derive(Debug, Clone, PartialEq)]
pub struct LinearGradient {
    /// CSS gradient angle in degrees (`0.0` = to top, `90.0` = to right, `180.0` = to bottom).
    pub angle_deg: f32,
    /// Ordered color stops (at least two).
    pub stops: Vec<GradientStop>,
}

/// 2D CSS `transform` combining translation and scale.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Transform2D {
    /// Horizontal translation in CSS pixels.
    pub translate_x: f32,
    /// Vertical translation in CSS pixels.
    pub translate_y: f32,
    /// Horizontal scale factor (default `1.0`).
    pub scale_x: f32,
    /// Vertical scale factor (default `1.0`).
    pub scale_y: f32,
}

impl Default for Transform2D {
    fn default() -> Self {
        Self {
            translate_x: 0.0,
            translate_y: 0.0,
            scale_x: 1.0,
            scale_y: 1.0,
        }
    }
}

impl Transform2D {
    /// Return `true` when this transform is the identity matrix.
    #[must_use]
    pub fn is_identity(self) -> bool {
        self.translate_x.abs() <= 0.001
            && self.translate_y.abs() <= 0.001
            && (self.scale_x - 1.0).abs() <= 0.001
            && (self.scale_y - 1.0).abs() <= 0.001
    }
}

/// Live pointer and focus state used to match `:hover`, `:focus`, and `:active` pseudo-classes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct InteractionState {
    /// Currently hovered DOM slot index, if any.
    pub hovered_slot: Option<u32>,
    /// Currently focused DOM slot index, if any.
    pub focused_slot: Option<u32>,
    /// Currently pressed/active DOM slot index, if any.
    pub active_slot: Option<u32>,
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

/// Flags indicating which margin edges are set to `auto`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MarginAuto {
    /// Whether `margin-top` is `auto`.
    pub top: bool,
    /// Whether `margin-right` is `auto`.
    pub right: bool,
    /// Whether `margin-bottom` is `auto`.
    pub bottom: bool,
    /// Whether `margin-left` is `auto`.
    pub left: bool,
}

/// Maximum number of explicit CSS Grid tracks retained per axis.
pub const MAX_GRID_TRACKS: usize = 32;

/// CSS `flex-direction` keyword.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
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
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum FlexWrap {
    /// Keep all flex items on a single line.
    #[default]
    NoWrap,
    /// Allow flex items to wrap onto multiple lines.
    Wrap,
}

/// CSS `justify-content` keyword.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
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
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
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
    /// Range `minmax(min, max)` track sizing function.
    MinMax {
        /// Minimum track size bound.
        min: GridTrackBound,
        /// Maximum track size bound.
        max: GridTrackBound,
    },
}

/// Bound inside a CSS Grid `minmax(min, max)` track sizing function.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum GridTrackBound {
    /// Fixed track bound in CSS pixels.
    Px(f32),
    /// Percentage track bound (`0.0..=100.0`).
    Percent(f32),
    /// Flexible fraction bound (valid in the `max` slot of `minmax()`).
    Fr(f32),
    /// Content-based automatic track bound.
    Auto,
}

/// CSS Grid line placement token (`auto`, integer line, or `span N`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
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
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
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
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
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
    /// Whether `text-overflow: ellipsis` truncates overflowing single-line text.
    pub text_overflow_ellipsis: bool,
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
    /// Right positioning offset.
    pub right: Length,
    /// Bottom positioning offset.
    pub bottom: Length,
    /// Left positioning offset.
    pub left: Length,
    /// Outer margin edges.
    pub margin: BoxEdges,
    /// Per-edge `auto` flags for outer margins.
    pub margin_auto: MarginAuto,
    /// Inner padding edges.
    pub padding: BoxEdges,
    /// Optional background fill color.
    pub background: Option<Color>,
    /// Optional `linear-gradient(...)` background fill.
    pub background_gradient: Option<LinearGradient>,
    /// Inherited text foreground color.
    pub color: Option<Color>,
    /// Optional border stroke color.
    pub border_color: Option<Color>,
    /// Uniform border stroke width in CSS pixels.
    pub border_width: f32,
    /// Uniform border corner radius in CSS pixels.
    pub border_radius: f32,
    /// Per-corner border radii in CSS pixels.
    pub border_radii: BorderRadii,
    /// Optional outer `box-shadow`.
    pub box_shadow: Option<BoxShadow>,
    /// Inherited font size in CSS pixels (default `16.0`).
    pub font_size: f32,
    /// Inherited primary font family name, or `None` for the default face.
    pub font_family: Option<String>,
    /// Inherited CSS font weight (`100..=900`, default `400`).
    pub font_weight: u16,
    /// Inherited italic/oblique font style flag (default `false`).
    pub font_italic: bool,
    /// Inherited CSS font stretch percentage (`50.0..=200.0`, default `100.0`).
    pub font_stretch: f32,
    /// Inherited `white-space` mode (default `normal`).
    pub white_space: WhiteSpace,
    /// Inherited explicit text direction from CSS `direction` or HTML `dir` (`None` = auto).
    pub direction: Option<crate::text_shaping::TextDirection>,
    /// Floating alignment mode (non-inherited, default `none`).
    pub float: Float,
    /// Inherited `text-transform` mode (default `none`).
    pub text_transform: TextTransform,
    /// Inherited `cursor` keyword (default `auto`).
    pub cursor: Cursor,
    /// Inherited `-webkit-text-security` flag marking masked sensitive input text.
    pub webkit_text_security: bool,
    /// Whether generated `::after` content ends with collapsible ASCII whitespace.
    pub after_ends_with_space: bool,
    /// Whether `isolation: isolate` creates a stacking context.
    pub isolation_isolate: bool,
    /// Whether a non-`none` `transform` creates a stacking context.
    pub has_transform: bool,
    /// Parsed 2D `transform` (`translate` / `scale`).
    pub transform: Transform2D,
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
    /// Flex item initial main size (default `auto`).
    pub flex_basis: Length,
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
    /// Optional CSS `container-type` (`normal`, `size`, `inline-size`).
    pub container_type: Option<String>,
    /// Optional CSS `container-name` identifier.
    pub container_name: Option<String>,
    /// Optional CSS `animation` shorthand/longhand state for forwards-fill keyframes.
    pub animation: Option<Box<AnimationSpec>>,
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
            text_overflow_ellipsis: false,
            width: Length::Auto,
            height: Length::Auto,
            min_width: Length::Auto,
            max_width: Length::Auto,
            min_height: Length::Auto,
            max_height: Length::Auto,
            top: Length::Auto,
            right: Length::Auto,
            bottom: Length::Auto,
            left: Length::Auto,
            margin: BoxEdges::default(),
            margin_auto: MarginAuto::default(),
            padding: BoxEdges::default(),
            background: None,
            background_gradient: None,
            color: None,
            border_color: None,
            border_width: 0.0,
            border_radius: 0.0,
            border_radii: BorderRadii::default(),
            box_shadow: None,
            font_size: 16.0,
            font_family: None,
            font_weight: 400,
            font_italic: false,
            font_stretch: 100.0,
            white_space: WhiteSpace::Normal,
            direction: None,
            float: Float::None,
            text_transform: TextTransform::None,
            cursor: Cursor::Auto,
            webkit_text_security: false,
            after_ends_with_space: false,
            isolation_isolate: false,
            has_transform: false,
            transform: Transform2D::default(),
            has_filter: false,
            has_clip_path: false,
            contain_paint: false,
            flex_direction: FlexDirection::Row,
            flex_wrap: FlexWrap::NoWrap,
            justify_content: JustifyContent::FlexStart,
            align_items: AlignItems::Stretch,
            flex_grow: 0.0,
            flex_shrink: 1.0,
            flex_basis: Length::Auto,
            gap: 0.0,
            row_gap: 0.0,
            column_gap: 0.0,
            grid_tracks: None,
            grid_column: GridPlacement::default(),
            grid_row: GridPlacement::default(),
            container_type: None,
            container_name: None,
            animation: None,
        }
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub(super) struct InheritedFlags {
    pub(super) visibility_set: bool,
    pub(super) pointer_events_set: bool,
    pub(super) text_security_set: bool,
    pub(super) color_set: bool,
    pub(super) font_size_set: bool,
    pub(super) white_space_set: bool,
    pub(super) direction_set: bool,
    pub(super) text_transform_set: bool,
    pub(super) cursor_set: bool,
}

#[derive(Debug, Clone)]
pub(super) struct Declaration {
    pub(super) property: Arc<str>,
    pub(super) value: Arc<str>,
    pub(super) normalized_value: Arc<str>,
    pub(super) important: bool,
    pub(super) has_var: bool,
}

#[derive(Debug, Clone)]
pub(super) struct StyleRule {
    pub(super) selector: Arc<Selector>,
    pub(super) declarations: Arc<[Declaration]>,
    pub(super) layer_rank: Option<usize>,
    pub(super) container_query: Option<ContainerQuery>,
    pub(super) scope: Option<ScopeRule>,
    pub(super) order: usize,
}
