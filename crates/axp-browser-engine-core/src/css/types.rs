//! Core CSS style value types and `ComputedStyle` record.

use super::at_rules_ext::{ContainerQuery, ScopeRule};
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

/// CSS `white-space` keyword.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum WhiteSpace {
    /// Collapse whitespace and wrap lines normally.
    #[default]
    Normal,
    /// Collapse whitespace and suppress line wrapping.
    NoWrap,
    /// Preserve whitespace and newlines without wrapping.
    Pre,
    /// Preserve whitespace and newlines while wrapping.
    PreWrap,
    /// Collapse whitespace, preserve newlines, and wrap.
    PreLine,
    /// Preserve whitespace and allow breaking on trailing spaces.
    BreakSpaces,
}

impl WhiteSpace {
    /// Canonical CSS serialization string.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::NoWrap => "nowrap",
            Self::Pre => "pre",
            Self::PreWrap => "pre-wrap",
            Self::PreLine => "pre-line",
            Self::BreakSpaces => "break-spaces",
        }
    }
}

/// CSS `float` keyword.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum Float {
    /// Element does not float.
    #[default]
    None,
    /// Float to the left side of the containing block.
    Left,
    /// Float to the right side of the containing block.
    Right,
    /// Float to the inline-start side of the containing block.
    InlineStart,
    /// Float to the inline-end side of the containing block.
    InlineEnd,
}

impl Float {
    /// Canonical CSS serialization string.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Left => "left",
            Self::Right => "right",
            Self::InlineStart => "inline-start",
            Self::InlineEnd => "inline-end",
        }
    }
}

/// CSS `text-transform` keyword.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum TextTransform {
    /// Leave text casing unchanged.
    #[default]
    None,
    /// Uppercase the first character of each word.
    Capitalize,
    /// Transform all characters to uppercase.
    Uppercase,
    /// Transform all characters to lowercase.
    Lowercase,
}

impl TextTransform {
    /// Canonical CSS serialization string.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Capitalize => "capitalize",
            Self::Uppercase => "uppercase",
            Self::Lowercase => "lowercase",
        }
    }
}

/// CSS `cursor` keyword.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum Cursor {
    /// User agent chooses cursor based on context.
    #[default]
    Auto,
    /// Platform default arrow cursor.
    Default,
    /// Hide the cursor.
    None,
    /// Context menu indicator cursor.
    ContextMenu,
    /// Help indicator cursor.
    Help,
    /// Link/interactive pointer cursor.
    Pointer,
    /// Busy-in-background progress cursor.
    Progress,
    /// Busy wait cursor.
    Wait,
    /// Spreadsheet cell selection cursor.
    Cell,
    /// Crosshair precision cursor.
    Crosshair,
    /// Horizontal text I-beam cursor.
    Text,
    /// Vertical text I-beam cursor.
    VerticalText,
    /// Alias/shortcut creation cursor.
    Alias,
    /// Copy drag cursor.
    Copy,
    /// Move drag cursor.
    Move,
    /// Drop disallowed cursor.
    NoDrop,
    /// Action disallowed cursor.
    NotAllowed,
    /// Open-hand grab cursor.
    Grab,
    /// Closed-hand grabbing cursor.
    Grabbing,
    /// Omnidirectional scroll cursor.
    AllScroll,
    /// Column resize cursor.
    ColResize,
    /// Row resize cursor.
    RowResize,
    /// North resize cursor.
    NResize,
    /// East resize cursor.
    EResize,
    /// South resize cursor.
    SResize,
    /// West resize cursor.
    WResize,
    /// North-east resize cursor.
    NeResize,
    /// North-west resize cursor.
    NwResize,
    /// South-east resize cursor.
    SeResize,
    /// South-west resize cursor.
    SwResize,
    /// East-west resize cursor.
    EwResize,
    /// North-south resize cursor.
    NsResize,
    /// North-east/south-west resize cursor.
    NeswResize,
    /// North-west/south-east resize cursor.
    NwseResize,
    /// Zoom-in cursor.
    ZoomIn,
    /// Zoom-out cursor.
    ZoomOut,
}

impl Cursor {
    /// Canonical CSS serialization string.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Default => "default",
            Self::None => "none",
            Self::ContextMenu => "context-menu",
            Self::Help => "help",
            Self::Pointer => "pointer",
            Self::Progress => "progress",
            Self::Wait => "wait",
            Self::Cell => "cell",
            Self::Crosshair => "crosshair",
            Self::Text => "text",
            Self::VerticalText => "vertical-text",
            Self::Alias => "alias",
            Self::Copy => "copy",
            Self::Move => "move",
            Self::NoDrop => "no-drop",
            Self::NotAllowed => "not-allowed",
            Self::Grab => "grab",
            Self::Grabbing => "grabbing",
            Self::AllScroll => "all-scroll",
            Self::ColResize => "col-resize",
            Self::RowResize => "row-resize",
            Self::NResize => "n-resize",
            Self::EResize => "e-resize",
            Self::SResize => "s-resize",
            Self::WResize => "w-resize",
            Self::NeResize => "ne-resize",
            Self::NwResize => "nw-resize",
            Self::SeResize => "se-resize",
            Self::SwResize => "sw-resize",
            Self::EwResize => "ew-resize",
            Self::NsResize => "ns-resize",
            Self::NeswResize => "nesw-resize",
            Self::NwseResize => "nwse-resize",
            Self::ZoomIn => "zoom-in",
            Self::ZoomOut => "zoom-out",
        }
    }
}

impl WhiteSpace {
    pub(super) fn parse(value: &str) -> Option<Self> {
        match value {
            "normal" => Some(Self::Normal),
            "nowrap" => Some(Self::NoWrap),
            "pre" => Some(Self::Pre),
            "pre-wrap" => Some(Self::PreWrap),
            "pre-line" => Some(Self::PreLine),
            "break-spaces" => Some(Self::BreakSpaces),
            _ => None,
        }
    }
}

impl Float {
    pub(super) fn parse(value: &str) -> Option<Self> {
        match value {
            "none" => Some(Self::None),
            "left" => Some(Self::Left),
            "right" => Some(Self::Right),
            "inline-start" => Some(Self::InlineStart),
            "inline-end" => Some(Self::InlineEnd),
            _ => None,
        }
    }
}

impl TextTransform {
    pub(super) fn parse(value: &str) -> Option<Self> {
        match value {
            "none" => Some(Self::None),
            "capitalize" => Some(Self::Capitalize),
            "uppercase" => Some(Self::Uppercase),
            "lowercase" => Some(Self::Lowercase),
            _ => None,
        }
    }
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
    /// Linear `calc()` expression combining a pixel offset and a percentage basis.
    Calc {
        /// Constant CSS pixel term.
        px: f32,
        /// Percentage term relative to the containing block (`0.0..=100.0`).
        pct: f32,
    },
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
    /// Left positioning offset.
    pub left: Length,
    /// Outer margin edges.
    pub margin: BoxEdges,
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
            left: Length::Auto,
            margin: BoxEdges::default(),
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
            gap: 0.0,
            row_gap: 0.0,
            column_gap: 0.0,
            grid_tracks: None,
            grid_column: GridPlacement::default(),
            grid_row: GridPlacement::default(),
            container_type: None,
            container_name: None,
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
    pub(super) property: String,
    pub(super) value: String,
    pub(super) normalized_value: String,
    pub(super) important: bool,
    pub(super) has_var: bool,
}

#[derive(Debug, Clone)]
pub(super) struct StyleRule {
    pub(super) selector: Selector,
    pub(super) declarations: Vec<Declaration>,
    pub(super) layer_rank: Option<usize>,
    pub(super) container_query: Option<ContainerQuery>,
    pub(super) scope: Option<ScopeRule>,
    pub(super) order: usize,
}
