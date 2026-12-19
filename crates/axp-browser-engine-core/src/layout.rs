//! Box layout, stacking-context hit testing, and pure-Rust RGBA software rasterizer.

use std::collections::HashMap;

use axp_browser_ipc::{MAX_NODES_PER_PATCH, WireGeometryScrollDelta};

use crate::css::{Color, ComputedStyle, Display, Length, Position, StyleMap, Visibility};
use crate::dom::{NodeKind, NodeSlot, SlabDom};
use crate::raster::render_boxes_rgba;

const MAX_LAYOUT_DEPTH: usize = 256;
const DEFAULT_CONTROL_WIDTH: f32 = 120.0;
const DEFAULT_CONTROL_HEIGHT: f32 = 24.0;
const DEFAULT_TEXT_HEIGHT: f32 = 20.0;

/// Viewport dimensions and scroll offset in CSS pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Viewport {
    /// Viewport width in CSS pixels.
    pub width: f32,
    /// Viewport height in CSS pixels.
    pub height: f32,
    /// Horizontal scroll offset in CSS pixels.
    pub scroll_x: f32,
    /// Vertical scroll offset in CSS pixels.
    pub scroll_y: f32,
}

impl Default for Viewport {
    fn default() -> Self {
        Self {
            width: 1280.0,
            height: 720.0,
            scroll_x: 0.0,
            scroll_y: 0.0,
        }
    }
}

/// Axis-aligned rectangle in document CSS pixels.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Rect {
    /// Left coordinate.
    pub x: f32,
    /// Top coordinate.
    pub y: f32,
    /// Rectangle width.
    pub width: f32,
    /// Rectangle height.
    pub height: f32,
}

impl Rect {
    /// Return `true` when `(px, py)` lies within `[x, x + width) x [y, y + height)`.
    #[must_use]
    pub fn contains(&self, px: f32, py: f32) -> bool {
        self.width > 0.0
            && self.height > 0.0
            && px >= self.x
            && px < self.x + self.width
            && py >= self.y
            && py < self.y + self.height
    }

    /// Intersect this rectangle with `other`, returning `None` if disjoint or empty.
    #[must_use]
    pub fn intersect(&self, other: &Self) -> Option<Self> {
        let x0 = self.x.max(other.x);
        let y0 = self.y.max(other.y);
        let x1 = (self.x + self.width).min(other.x + other.width);
        let y1 = (self.y + self.height).min(other.y + other.height);
        if x1 <= x0 || y1 <= y0 {
            return None;
        }
        Some(Self {
            x: x0,
            y: y0,
            width: x1 - x0,
            height: y1 - y0,
        })
    }

    /// Convert to `[x, y, width, height]`.
    #[must_use]
    pub fn to_array(&self) -> [f32; 4] {
        [self.x, self.y, self.width, self.height]
    }
}

/// Stacking layer separating normal flow from top-layer dialogs and popovers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum HitLayer {
    /// Normal document stacking layers.
    Normal,
    /// Top-layer modal `<dialog open>` and `[popover]` surfaces.
    TopLayer,
}

/// Laid-out box stored in paint order inside `LayoutTree`.
#[derive(Debug, Clone, PartialEq)]
pub struct LayoutBox {
    /// Slab slot index.
    pub slot_index: u32,
    /// Slab slot generation.
    pub slot_generation: u32,
    /// Document-space border box bounds.
    pub bounds: Rect,
    /// Optional ancestor `overflow: hidden` clip rectangle.
    pub clip_rect: Option<Rect>,
    /// Stacking layer (`Normal` or `TopLayer`).
    pub layer: HitLayer,
    /// Effective stacking context `z-index`.
    pub z_index: i32,
    /// Ascending paint order assigned during tree walk.
    pub paint_order: u32,
    /// Whether `visibility` is `Visible`.
    pub visible: bool,
    /// Whether `pointer-events: none` excludes this box from hit testing.
    pub pointer_events_none: bool,
    /// Whether this box represents a raw text node (excluded from direct hit-test targeting).
    pub is_text: bool,
    /// Whether this box is `disabled` or lies inside an `inert` subtree.
    pub inert_or_disabled: bool,
    /// Whether this box holds password or `-webkit-text-security` content requiring redaction.
    pub is_sensitive: bool,
    /// Whether `position: sticky` clamped this box.
    pub is_sticky: bool,
    /// Whether `position: fixed` anchored this box to the viewport.
    pub is_fixed: bool,
    /// Optional background fill color.
    pub background: Option<Color>,
    /// Optional border stroke color.
    pub border_color: Option<Color>,
    /// Uniform border stroke width in CSS pixels.
    pub border_width: f32,
    /// Effective opacity clamped to `0.0..=1.0`.
    pub opacity: f32,
}

/// Result of a stacking-context hit test at a document coordinate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HitTestOutcome {
    /// Hit landed on a live, interactive box.
    Hit {
        /// Slot index of the hit box.
        slot_index: u32,
    },
    /// Hit landed on an `inert` or `disabled` box, blocking click-through.
    BlockedByInert {
        /// Slot index of the blocking inert or disabled box.
        slot_index: u32,
    },
    /// No visible, pointer-event-eligible box covered the point.
    Miss,
}

/// Computed layout tree sorted in paint order.
#[derive(Debug, Clone, Default)]
pub struct LayoutTree {
    viewport: Viewport,
    boxes: Vec<LayoutBox>,
    by_slot: HashMap<u32, usize>,
}

impl LayoutTree {
    /// Return the viewport used to compute this layout tree.
    #[must_use]
    pub fn viewport(&self) -> Viewport {
        self.viewport
    }

    /// Return all laid-out boxes in ascending paint order.
    #[must_use]
    pub fn boxes(&self) -> &[LayoutBox] {
        &self.boxes
    }

    /// Return the `LayoutBox` for `slot_index` if rendered.
    #[must_use]
    pub fn get(&self, slot_index: u32) -> Option<&LayoutBox> {
        self.by_slot
            .get(&slot_index)
            .and_then(|&i| self.boxes.get(i))
    }

    /// Return `[x, y, width, height]` bounds for `slot_index` if present in the layout tree.
    #[must_use]
    pub fn bounds(&self, slot_index: u32) -> Option<[f32; 4]> {
        self.get(slot_index).map(|b| b.bounds.to_array())
    }

    /// Return `true` when `slot_index` is laid out and `visible`.
    #[must_use]
    pub fn is_rendered(&self, slot_index: u32) -> bool {
        self.get(slot_index).is_some_and(|b| b.visible)
    }

    /// Hit-test `(x, y)` in reverse paint order (`TopLayer` > `Normal`, `z_index` desc, `paint_order` desc).
    #[must_use]
    pub fn hit_test_point(&self, x: f32, y: f32) -> HitTestOutcome {
        for b in self.boxes.iter().rev() {
            if !b.visible || b.pointer_events_none || b.is_text {
                continue;
            }
            if let Some(clip) = b.clip_rect
                && !clip.contains(x, y)
            {
                continue;
            }
            if b.bounds.contains(x, y) {
                if b.inert_or_disabled {
                    return HitTestOutcome::BlockedByInert {
                        slot_index: b.slot_index,
                    };
                }
                return HitTestOutcome::Hit {
                    slot_index: b.slot_index,
                };
            }
        }
        HitTestOutcome::Miss
    }

    /// Emit bounded `WireGeometryScrollDelta` entries for the current viewport scroll state.
    #[must_use]
    pub fn geometry_scroll_deltas(
        &self,
        scroll_x: f32,
        scroll_y: f32,
    ) -> Vec<WireGeometryScrollDelta> {
        self.boxes
            .iter()
            .take(MAX_NODES_PER_PATCH)
            .map(|b| WireGeometryScrollDelta {
                slot_index: b.slot_index,
                slot_generation: b.slot_generation,
                scroll_x,
                scroll_y,
                bounds: b.bounds.to_array(),
            })
            .collect()
    }

    /// Render the visible viewport into an RGBA8 buffer capped at `(max_width, max_height)`.
    ///
    /// Sensitive boxes (`input[type=password]` and `-webkit-text-security`) are
    /// overwritten with opaque `[0x18, 0x18, 0x18, 0xFF]`.
    #[must_use]
    pub fn render_rgba(&self, max_width: u32, max_height: u32) -> (u32, u32, Vec<u8>) {
        render_boxes_rgba(&self.boxes, self.viewport, max_width, max_height)
    }
}

#[derive(Debug, Clone, Copy)]
struct LayoutCtx {
    container: Rect,
    clip: Option<Rect>,
    layer: HitLayer,
    z_index: i32,
    inert: bool,
    in_flex: bool,
    depth: usize,
}

struct LayoutBuilder<'a> {
    dom: &'a SlabDom,
    styles: &'a StyleMap,
    viewport: Viewport,
    boxes: Vec<LayoutBox>,
    next_paint_order: u32,
}

/// Compute a paint-ordered `LayoutTree` over `dom` using resolved `styles` and `viewport`.
#[must_use]
pub fn compute_layout(dom: &SlabDom, styles: &StyleMap, viewport: Viewport) -> LayoutTree {
    let mut builder = LayoutBuilder {
        dom,
        styles,
        viewport,
        boxes: Vec::with_capacity(dom.len().min(65_536)),
        next_paint_order: 0,
    };
    let root_ctx = LayoutCtx {
        container: Rect {
            x: 0.0,
            y: 0.0,
            width: viewport.width.max(1.0),
            height: viewport.height.max(1.0),
        },
        clip: None,
        layer: HitLayer::Normal,
        z_index: 0,
        inert: false,
        in_flex: false,
        depth: 0,
    };
    let _ = builder.layout_node(dom.document_slot(), root_ctx, 0.0, 0.0, None);

    builder
        .boxes
        .sort_by_key(|b| (b.layer, b.z_index, b.paint_order));
    let by_slot = builder
        .boxes
        .iter()
        .enumerate()
        .map(|(idx, b)| (b.slot_index, idx))
        .collect();
    LayoutTree {
        viewport,
        boxes: builder.boxes,
        by_slot,
    }
}

impl LayoutBuilder<'_> {
    fn layout_node(
        &mut self,
        slot_idx: u32,
        ctx: LayoutCtx,
        origin_x: f32,
        origin_y: f32,
        forced_width: Option<f32>,
    ) -> f32 {
        if ctx.depth > MAX_LAYOUT_DEPTH {
            return 0.0;
        }
        let Some(slot) = self.dom.get(slot_idx) else {
            return 0.0;
        };
        let default_style = ComputedStyle::default();
        let style = self.styles.get(&slot_idx).unwrap_or(&default_style);
        if style.display == Display::None || matches!(slot.kind, NodeKind::Comment(_)) {
            return 0.0;
        }

        let is_open_dialog = slot
            .tag()
            .is_some_and(|t| t.eq_ignore_ascii_case("dialog") && slot.attr("open").is_some());
        let (layer, z_index) = resolve_stacking(slot, style, ctx, is_open_dialog);
        let inert_or_disabled = ctx.inert || slot.attr("inert").is_some() || slot.disabled;
        let is_sensitive = style.webkit_text_security || is_password_input(slot);

        let (x, y) = self.compute_origin(style, ctx, origin_x, origin_y, is_open_dialog);
        let width = forced_width.unwrap_or_else(|| resolve_width(slot, style, ctx.container.width));

        let paint_order = self.next_paint_order;
        self.next_paint_order = self.next_paint_order.saturating_add(1);
        let box_idx = self.boxes.len();
        self.boxes.push(LayoutBox {
            slot_index: slot.slot_index,
            slot_generation: slot.generation,
            bounds: Rect {
                x,
                y,
                width,
                height: 0.0,
            },
            clip_rect: ctx.clip,
            layer,
            z_index,
            paint_order,
            visible: style.visibility == Visibility::Visible,
            pointer_events_none: style.pointer_events_none,
            is_text: matches!(slot.kind, NodeKind::Text(_)),
            inert_or_disabled,
            is_sensitive,
            is_sticky: style.position == Position::Sticky,
            is_fixed: style.position == Position::Fixed,
            background: style.background,
            border_color: style.border_color,
            border_width: style.border_width,
            opacity: style.opacity,
        });

        let explicit_h = resolve_length(style.height, ctx.container.height);
        let child_ctx = build_child_ctx(
            style,
            ctx,
            x,
            y,
            width,
            explicit_h,
            layer,
            z_index,
            inert_or_disabled,
        );

        let content_h = self.layout_children(slot, style.display, child_ctx);
        let mut height = explicit_h.unwrap_or(content_h + style.padding.top + style.padding.bottom);
        if explicit_h.is_none() && height <= 0.0 {
            height = intrinsic_empty_height(slot, style);
        }
        if is_open_dialog && explicit_h.is_none() && style.position == Position::Static {
            height = height.max(self.viewport.height);
        }

        if let Some(b) = self.boxes.get_mut(box_idx) {
            b.bounds.height = height;
        }
        height + style.margin.top + style.margin.bottom
    }

    fn compute_origin(
        &self,
        style: &ComputedStyle,
        ctx: LayoutCtx,
        origin_x: f32,
        origin_y: f32,
        is_open_dialog: bool,
    ) -> (f32, f32) {
        let top_px = resolve_length(style.top, ctx.container.height).unwrap_or(0.0);
        let left_px = resolve_length(style.left, ctx.container.width).unwrap_or(0.0);
        match style.position {
            Position::Static => {
                if is_open_dialog {
                    (
                        self.viewport.scroll_x + style.margin.left,
                        self.viewport.scroll_y + style.margin.top,
                    )
                } else {
                    (origin_x + style.margin.left, origin_y + style.margin.top)
                }
            }
            Position::Relative => (
                origin_x + style.margin.left + left_px,
                origin_y + style.margin.top + top_px,
            ),
            Position::Absolute => (
                ctx.container.x + left_px + style.margin.left,
                ctx.container.y + top_px + style.margin.top,
            ),
            Position::Fixed => (
                self.viewport.scroll_x + left_px + style.margin.left,
                self.viewport.scroll_y + top_px + style.margin.top,
            ),
            Position::Sticky => {
                let natural_y = origin_y + style.margin.top;
                let clamped_y = natural_y.max(self.viewport.scroll_y + top_px);
                (origin_x + style.margin.left + left_px, clamped_y)
            }
        }
    }

    fn layout_children(&mut self, slot: &NodeSlot, display: Display, ctx: LayoutCtx) -> f32 {
        match display {
            Display::Flex => self.layout_flex_row(slot, ctx),
            Display::TableRow => self.layout_table_row(slot, ctx),
            _ => self.layout_block_flow(slot, ctx),
        }
    }

    fn layout_block_flow(&mut self, slot: &NodeSlot, ctx: LayoutCtx) -> f32 {
        let mut cursor_y = ctx.container.y;
        for &child in &slot.children {
            let outer_h = self.layout_node(child, ctx, ctx.container.x, cursor_y, None);
            let is_out_of_flow = self
                .styles
                .get(&child)
                .is_some_and(|s| matches!(s.position, Position::Absolute | Position::Fixed));
            if !is_out_of_flow {
                cursor_y += outer_h;
            }
        }
        (cursor_y - ctx.container.y).max(0.0)
    }

    fn layout_flex_row(&mut self, slot: &NodeSlot, ctx: LayoutCtx) -> f32 {
        let mut cursor_x = ctx.container.x;
        let mut max_h = 0.0f32;
        for &child in &slot.children {
            let child_idx = self.boxes.len();
            let outer_h = self.layout_node(child, ctx, cursor_x, ctx.container.y, None);
            if let Some(child_box) = self.boxes.get(child_idx) {
                let margin = self
                    .styles
                    .get(&child)
                    .map_or(0.0, |s| s.margin.left + s.margin.right);
                cursor_x += child_box.bounds.width + margin;
            }
            max_h = max_h.max(outer_h);
        }
        max_h
    }

    fn layout_table_row(&mut self, slot: &NodeSlot, ctx: LayoutCtx) -> f32 {
        let visible_cells: Vec<u32> = slot
            .children
            .iter()
            .copied()
            .filter(|id| {
                self.styles
                    .get(id)
                    .is_none_or(|s| s.display != Display::None)
            })
            .collect();
        if visible_cells.is_empty() {
            return 0.0;
        }
        let default_cell_w = (ctx.container.width / visible_cells.len() as f32).max(1.0);
        let mut cursor_x = ctx.container.x;
        let mut max_h = 0.0f32;
        for cell in visible_cells {
            let forced = match self.styles.get(&cell).map(|s| s.width) {
                Some(Length::Px(w)) => Some(w),
                Some(Length::Percent(p)) => Some(ctx.container.width * p / 100.0),
                _ => Some(default_cell_w),
            };
            let cell_w = forced.unwrap_or(default_cell_w);
            let outer_h = self.layout_node(cell, ctx, cursor_x, ctx.container.y, forced);
            cursor_x += cell_w;
            max_h = max_h.max(outer_h);
        }
        max_h
    }
}

fn resolve_stacking(
    slot: &NodeSlot,
    style: &ComputedStyle,
    ctx: LayoutCtx,
    is_open_dialog: bool,
) -> (HitLayer, i32) {
    let creates_top_layer = is_open_dialog || slot.attr("popover").is_some();
    let respects_z_index = style.position != Position::Static || ctx.in_flex;
    let effective_z_prop = if respects_z_index {
        style.z_index
    } else {
        None
    };
    let creates_stacking = creates_top_layer
        || effective_z_prop.is_some()
        || style.opacity < 1.0
        || style.isolation_isolate
        || style.has_transform
        || style.has_filter
        || style.has_clip_path
        || style.contain_paint;
    let layer = if creates_top_layer {
        HitLayer::TopLayer
    } else {
        ctx.layer
    };
    let z_index = if creates_stacking {
        effective_z_prop.unwrap_or(ctx.z_index)
    } else {
        ctx.z_index
    };
    (layer, z_index)
}

#[allow(clippy::too_many_arguments)]
fn build_child_ctx(
    style: &ComputedStyle,
    ctx: LayoutCtx,
    x: f32,
    y: f32,
    width: f32,
    explicit_h: Option<f32>,
    layer: HitLayer,
    z_index: i32,
    inert: bool,
) -> LayoutCtx {
    let inner_w = (width - style.padding.left - style.padding.right).max(0.0);
    let inner_h = explicit_h.unwrap_or(ctx.container.height);
    let clip = if style.overflow_hidden {
        let clip_box = Rect {
            x,
            y,
            width,
            height: inner_h,
        };
        Some(match ctx.clip {
            Some(parent) => parent.intersect(&clip_box).unwrap_or_default(),
            None => clip_box,
        })
    } else {
        ctx.clip
    };
    LayoutCtx {
        container: Rect {
            x: x + style.padding.left,
            y: y + style.padding.top,
            width: inner_w,
            height: inner_h,
        },
        clip,
        layer,
        z_index,
        inert,
        in_flex: style.display == Display::Flex,
        depth: ctx.depth.saturating_add(1),
    }
}

fn resolve_length(len: Length, basis: f32) -> Option<f32> {
    match len {
        Length::Auto => None,
        Length::Px(px) => Some(px),
        Length::Percent(pct) => Some(basis * pct / 100.0),
    }
}

fn resolve_width(slot: &NodeSlot, style: &ComputedStyle, container_w: f32) -> f32 {
    if let Some(w) = resolve_length(style.width, container_w) {
        return w.max(0.0);
    }
    let avail = (container_w - style.margin.left - style.margin.right).max(0.0);
    match style.display {
        Display::Block | Display::Flex | Display::Table | Display::TableRow => avail,
        Display::TableCell => avail,
        Display::Inline => {
            if matches!(slot.tag(), Some("button" | "input" | "textarea" | "select")) {
                avail.min(DEFAULT_CONTROL_WIDTH)
            } else {
                avail
            }
        }
        Display::None => 0.0,
    }
}

fn intrinsic_empty_height(slot: &NodeSlot, style: &ComputedStyle) -> f32 {
    match &slot.kind {
        NodeKind::Text(t) if !t.trim().is_empty() => DEFAULT_TEXT_HEIGHT,
        NodeKind::Element { tag }
            if matches!(tag.as_str(), "button" | "input" | "textarea" | "select") =>
        {
            DEFAULT_CONTROL_HEIGHT
        }
        _ if style.border_width > 0.0 || style.background.is_some() => DEFAULT_TEXT_HEIGHT,
        _ => 0.0,
    }
}

fn is_password_input(slot: &NodeSlot) -> bool {
    slot.tag().is_some_and(|t| t.eq_ignore_ascii_case("input"))
        && slot
            .attr("type")
            .is_some_and(|t| t.eq_ignore_ascii_case("password"))
}
