//! Bridge translating `SlabDom` and `StyleMap` into a `taffy` Block/Flex/Grid layout tree.

use std::sync::OnceLock;

use skrifa::FontRef;
use taffy::style_helpers::{
    auto as taffy_auto, fr as taffy_fr, length as taffy_length, line as taffy_line,
    span as taffy_span,
};
use taffy::{
    AvailableSpace, Dimension, GridTemplateComponent, LengthPercentage, LengthPercentageAuto,
    NodeId, Size, TaffyTree, TrackSizingFunction,
};

use crate::css::{
    AlignItems, ComputedStyle, Display, FlexDirection, FlexWrap, GridLine, GridPlacement,
    GridTrack, JustifyContent, Length, Position, StyleMap, Visibility,
};
use crate::dom::{NodeKind, NodeSlot, ShadowMode, SlabDom};
use crate::fonts::resolve_bundled_orlo_font;
use crate::images::DecodedImageCache;

use super::block_fast::{compute_block_fast_layout, uses_flex_or_grid};
use super::intrinsic::intrinsic_media_size;
use super::text_measure::{measure_min_content_width, measure_text_block};
use super::tree::{BoxPaintEffects, HitLayer, LayoutBox, LayoutTree, Rect, Viewport};

pub(super) const MAX_LAYOUT_DEPTH: usize = 256;
pub(super) const DEFAULT_CONTROL_WIDTH: f32 = 120.0;
pub(super) const DEFAULT_CONTROL_HEIGHT: f32 = 24.0;
pub(super) const DEFAULT_TEXT_HEIGHT: f32 = 20.0;
pub(super) const DEFAULT_VIDEO_WIDTH: f32 = 300.0;
pub(super) const DEFAULT_VIDEO_HEIGHT: f32 = 150.0;
pub(super) const DEFAULT_IFRAME_WIDTH: f32 = 300.0;
pub(super) const DEFAULT_IFRAME_HEIGHT: f32 = 150.0;
pub(super) const DEFAULT_AUDIO_WIDTH: f32 = 300.0;
pub(super) const DEFAULT_AUDIO_HEIGHT: f32 = 24.0;

#[derive(Debug, Clone, Copy)]
pub(super) struct ExtractCtx {
    pub(super) origin_x: f32,
    pub(super) origin_y: f32,
    pub(super) container_w: f32,
    pub(super) container_h: f32,
    pub(super) clip: Option<Rect>,
    pub(super) layer: HitLayer,
    pub(super) z_index: i32,
    pub(super) inert: bool,
    pub(super) sensitive: bool,
    pub(super) in_flex_or_grid: bool,
    pub(super) parent_slot: Option<u32>,
    pub(super) offset_parent_slot: Option<u32>,
    pub(super) depth: usize,
}

struct Bridge<'a> {
    dom: &'a SlabDom,
    styles: &'a StyleMap,
    images: Option<&'a DecodedImageCache>,
    base_url: Option<&'a str>,
    viewport: Viewport,
    taffy: TaffyTree<u32>,
    boxes: Vec<LayoutBox>,
    next_paint_order: u32,
}

pub(super) fn cached_default_font() -> Option<&'static FontRef<'static>> {
    static DEFAULT_FONT: OnceLock<Option<FontRef<'static>>> = OnceLock::new();
    DEFAULT_FONT
        .get_or_init(|| FontRef::new(resolve_bundled_orlo_font(None, 400, false)).ok())
        .as_ref()
}

/// Compute a paint-ordered `LayoutTree` over `dom` using `taffy` for Block, Flexbox, and Grid.
#[must_use]
pub fn compute_layout(dom: &SlabDom, styles: &StyleMap, viewport: Viewport) -> LayoutTree {
    compute_layout_with_images(dom, styles, viewport, None, None)
}

/// Compute a paint-ordered `LayoutTree` over `dom`, resolving intrinsic `<img>` dimensions
/// from `images` when `width`/`height` HTML attributes are omitted.
#[must_use]
pub fn compute_layout_with_images(
    dom: &SlabDom,
    styles: &StyleMap,
    viewport: Viewport,
    images: Option<&DecodedImageCache>,
    base_url: Option<&str>,
) -> LayoutTree {
    let vp_w = finite_or(viewport.width, 1.0).max(1.0);
    let vp_h = finite_or(viewport.height, 1.0).max(1.0);
    let safe_viewport = Viewport {
        width: vp_w,
        height: vp_h,
        scroll_x: finite_or(viewport.scroll_x, 0.0),
        scroll_y: finite_or(viewport.scroll_y, 0.0),
    };

    if !uses_flex_or_grid(styles) {
        return compute_block_fast_layout(dom, styles, safe_viewport, images, base_url);
    }

    let mut bridge = Bridge {
        dom,
        styles,
        images,
        base_url,
        viewport: safe_viewport,
        taffy: TaffyTree::new(),
        boxes: Vec::with_capacity(dom.len()),
        next_paint_order: 0,
    };

    let root_slot = dom.document_slot();
    let mut visiting = vec![false; dom.slot_capacity()];
    let Some(root_id) = bridge.build_node(root_slot, None, 0, &mut visiting) else {
        return LayoutTree::new(safe_viewport, Vec::new(), 0);
    };

    let default_font = cached_default_font();
    let available = Size {
        width: AvailableSpace::Definite(vp_w),
        height: AvailableSpace::Definite(vp_h),
    };
    let layout_res = bridge.taffy.compute_layout_with_measure(
        root_id,
        available,
        |inputs, _node_id, node_ctx, _style| {
            let fallback = Size {
                width: inputs.known_dimensions.width.unwrap_or(0.0),
                height: inputs.known_dimensions.height.unwrap_or(0.0),
            };
            let Some(&mut slot_idx) = node_ctx else {
                return taffy::LayoutOutput::from_outer_size(fallback);
            };
            let Some(slot) = dom.get(slot_idx) else {
                return taffy::LayoutOutput::from_outer_size(fallback);
            };
            let NodeKind::Text(ref text) = slot.kind else {
                return taffy::LayoutOutput::from_outer_size(fallback);
            };
            if text.trim().is_empty() {
                return taffy::LayoutOutput::from_outer_size(fallback);
            }
            let font_px = styles.get(&slot_idx).map_or(16.0, |s| s.font_size.max(6.0));
            let (measured_w, measured_h) = if inputs.known_dimensions.width.is_none()
                && matches!(inputs.available_space.width, AvailableSpace::MinContent)
            {
                let min_w = measure_min_content_width(default_font, text, font_px);
                let (_, h) = measure_text_block(default_font, text, font_px, Some(min_w.max(1.0)));
                (min_w, h)
            } else {
                let max_w = inputs
                    .known_dimensions
                    .width
                    .or(match inputs.available_space.width {
                        AvailableSpace::Definite(w) => Some(w),
                        AvailableSpace::MinContent | AvailableSpace::MaxContent => None,
                    });
                measure_text_block(default_font, text, font_px, max_w)
            };
            taffy::LayoutOutput::from_outer_size(Size {
                width: inputs.known_dimensions.width.unwrap_or(measured_w),
                height: inputs.known_dimensions.height.unwrap_or(measured_h),
            })
        },
    );
    if layout_res.is_err() {
        return LayoutTree::new(safe_viewport, Vec::new(), 0);
    }

    let root_ctx = ExtractCtx {
        origin_x: 0.0,
        origin_y: 0.0,
        container_w: vp_w,
        container_h: vp_h,
        clip: None,
        layer: HitLayer::Normal,
        z_index: 0,
        inert: false,
        sensitive: false,
        in_flex_or_grid: false,
        parent_slot: None,
        offset_parent_slot: None,
        depth: 0,
    };
    bridge.extract_node(root_id, root_ctx);

    bridge
        .boxes
        .sort_by_key(|b| (b.layer, b.z_index, b.paint_order));
    LayoutTree::new(safe_viewport, bridge.boxes, dom.len())
}

impl Bridge<'_> {
    fn build_node(
        &mut self,
        slot_idx: u32,
        parent_display: Option<Display>,
        depth: usize,
        visiting: &mut [bool],
    ) -> Option<NodeId> {
        let idx = slot_idx as usize;
        if depth > MAX_LAYOUT_DEPTH || idx >= visiting.len() || visiting[idx] {
            return None;
        }
        visiting[idx] = true;
        let result = self.build_node_inner(slot_idx, parent_display, depth, visiting);
        visiting[idx] = false;
        result
    }

    fn build_node_inner(
        &mut self,
        slot_idx: u32,
        parent_display: Option<Display>,
        depth: usize,
        visiting: &mut [bool],
    ) -> Option<NodeId> {
        let slot = self.dom.get(slot_idx)?;
        if should_skip_slot(slot, self.styles) {
            return None;
        }

        let default_style = ComputedStyle::default();
        let style = self.styles.get(&slot_idx).unwrap_or(&default_style);
        let taffy_style = translate_style(
            slot,
            style,
            parent_display,
            self.viewport,
            self.images,
            self.base_url,
        );
        let next_depth = depth.saturating_add(1);

        let mut child_ids = Vec::new();
        for &child in &slot.children {
            if let Some(child_id) =
                self.build_node(child, Some(style.display), next_depth, visiting)
            {
                child_ids.push(child_id);
            }
        }
        if let Some(sr_slot) = slot.shadow_root
            && let Some(sr) = self.dom.get(sr_slot)
            && matches!(sr.kind, NodeKind::ShadowRoot(ShadowMode::Open))
            && let Some(sr_id) = self.build_node(sr_slot, Some(style.display), next_depth, visiting)
        {
            child_ids.push(sr_id);
        }

        let node_id = if child_ids.is_empty() {
            self.taffy.new_leaf_with_context(taffy_style, slot_idx)
        } else {
            let created = self.taffy.new_with_children(taffy_style, &child_ids);
            if let Ok(id) = created {
                let _ = self.taffy.set_node_context(id, Some(slot_idx));
                Ok(id)
            } else {
                created
            }
        };
        node_id.ok()
    }

    fn extract_node(&mut self, node_id: NodeId, ctx: ExtractCtx) {
        if ctx.depth > MAX_LAYOUT_DEPTH {
            return;
        }
        let Some(&slot_idx) = self.taffy.get_node_context(node_id) else {
            return;
        };
        let Some(slot) = self.dom.get(slot_idx) else {
            return;
        };
        let Ok(layout) = self.taffy.layout(node_id).copied() else {
            return;
        };

        let default_style = ComputedStyle::default();
        let style = self.styles.get(&slot_idx).unwrap_or(&default_style);
        let is_open_dialog = is_open_dialog_slot(slot);
        let (layer, z_index) = resolve_stacking(slot, style, ctx, is_open_dialog);
        let inert_or_disabled = ctx.inert || slot.attr("inert").is_some() || slot.disabled;
        let is_sensitive = ctx.sensitive || style.webkit_text_security || is_sensitive_slot(slot);

        let (raw_x, raw_y) = resolve_viewport_origin(
            style,
            ctx,
            layout.location.x,
            layout.location.y,
            self.viewport,
            is_open_dialog,
        );
        let x = finite_or(raw_x, 0.0);
        let y = finite_or(raw_y, 0.0);
        let width = finite_or(layout.size.width, 0.0).max(0.0);
        let height = finite_or(layout.size.height, 0.0).max(0.0);

        let paint_order = self.next_paint_order;
        self.next_paint_order = self.next_paint_order.saturating_add(1);
        self.boxes.push(LayoutBox {
            slot_index: slot.slot_index,
            slot_generation: slot.generation,
            parent_slot: ctx.parent_slot,
            offset_parent_slot: ctx.offset_parent_slot,
            bounds: Rect {
                x,
                y,
                width,
                height,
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
            color: style.color,
            border_color: style.border_color,
            border_width: style.border_width,
            border_radius: style.border_radius,
            font_size: style.font_size,
            opacity: style.opacity,
            effects: BoxPaintEffects::from_style(style),
        });

        let child_ctx = build_child_ctx(
            style,
            ctx,
            slot.slot_index,
            x,
            y,
            width,
            height,
            layer,
            z_index,
            inert_or_disabled,
            is_sensitive,
        );
        if let Ok(children) = self.taffy.children(node_id) {
            for child_id in children {
                self.extract_node(child_id, child_ctx);
            }
        }
    }
}

pub(super) fn should_skip_slot(slot: &NodeSlot, styles: &StyleMap) -> bool {
    if matches!(
        slot.kind,
        NodeKind::Comment(_) | NodeKind::ShadowRoot(ShadowMode::Closed)
    ) {
        return true;
    }
    if slot.tag().is_some_and(|tag| {
        tag.eq_ignore_ascii_case("script")
            || tag.eq_ignore_ascii_case("style")
            || tag.eq_ignore_ascii_case("meta")
    }) {
        return true;
    }
    styles
        .get(&slot.slot_index)
        .is_some_and(|s| s.display == Display::None)
}

fn translate_style(
    slot: &NodeSlot,
    style: &ComputedStyle,
    parent_display: Option<Display>,
    viewport: Viewport,
    images: Option<&DecodedImageCache>,
    base_url: Option<&str>,
) -> taffy::Style {
    let display = match style.display {
        Display::None => taffy::Display::None,
        Display::Flex | Display::TableRow => taffy::Display::Flex,
        Display::Grid => taffy::Display::Grid,
        Display::Block | Display::Inline | Display::Table | Display::TableCell => {
            taffy::Display::Block
        }
    };
    let position = match style.position {
        Position::Absolute | Position::Fixed => taffy::Position::Absolute,
        Position::Static | Position::Relative | Position::Sticky => taffy::Position::Relative,
    };
    let inset = if style.position == Position::Absolute {
        taffy::Rect {
            left: to_lpa(style.left),
            right: taffy_auto(),
            top: to_lpa(style.top),
            bottom: taffy_auto(),
        }
    } else {
        taffy::Rect::auto()
    };

    let min_height = if is_open_dialog_slot(slot) && style.position == Position::Static {
        LengthPercentageAuto::length(finite_or(viewport.height, 0.0).max(0.0))
    } else {
        to_lpa(style.min_height)
    };

    let mut out = taffy::Style {
        display,
        position,
        inset,
        size: Size {
            width: resolve_taffy_width(slot, style, viewport, images, base_url),
            height: resolve_taffy_height(slot, style, images, base_url),
        },
        min_size: Size {
            width: to_lpa(style.min_width),
            height: min_height,
        },
        max_size: Size {
            width: to_lpa(style.max_width),
            height: to_lpa(style.max_height),
        },
        grid_column: map_grid_placement(style.grid_column),
        grid_row: map_grid_placement(style.grid_row),
        ..Default::default()
    };
    apply_box_edges(&mut out, style);
    apply_flex_grid_style(&mut out, style, parent_display);
    out
}

fn apply_box_edges(out: &mut taffy::Style, style: &ComputedStyle) {
    let bw = finite_or(style.border_width, 0.0).max(0.0);
    out.margin = taffy::Rect {
        left: LengthPercentageAuto::length(finite_or(style.margin.left, 0.0)),
        right: LengthPercentageAuto::length(finite_or(style.margin.right, 0.0)),
        top: LengthPercentageAuto::length(finite_or(style.margin.top, 0.0)),
        bottom: LengthPercentageAuto::length(finite_or(style.margin.bottom, 0.0)),
    };
    out.padding = taffy::Rect {
        left: LengthPercentage::length(finite_or(style.padding.left, 0.0).max(0.0)),
        right: LengthPercentage::length(finite_or(style.padding.right, 0.0).max(0.0)),
        top: LengthPercentage::length(finite_or(style.padding.top, 0.0).max(0.0)),
        bottom: LengthPercentage::length(finite_or(style.padding.bottom, 0.0).max(0.0)),
    };
    out.border = taffy::Rect {
        left: LengthPercentage::length(bw),
        right: LengthPercentage::length(bw),
        top: LengthPercentage::length(bw),
        bottom: LengthPercentage::length(bw),
    };
}

fn apply_flex_grid_style(
    out: &mut taffy::Style,
    style: &ComputedStyle,
    parent_display: Option<Display>,
) {
    out.flex_direction = if style.display == Display::TableRow {
        taffy::FlexDirection::Row
    } else {
        match style.flex_direction {
            FlexDirection::Row => taffy::FlexDirection::Row,
            FlexDirection::Column => taffy::FlexDirection::Column,
            FlexDirection::RowReverse => taffy::FlexDirection::RowReverse,
            FlexDirection::ColumnReverse => taffy::FlexDirection::ColumnReverse,
        }
    };
    out.flex_wrap = match style.flex_wrap {
        FlexWrap::NoWrap => taffy::FlexWrap::NoWrap,
        FlexWrap::Wrap => taffy::FlexWrap::Wrap,
    };
    out.justify_content = map_justify_content(style.justify_content);
    out.align_items = map_align_items(style.align_items);
    out.flex_grow = if parent_display == Some(Display::TableRow) && style.width == Length::Auto {
        1.0
    } else {
        finite_or(style.flex_grow, 0.0).max(0.0)
    };
    out.flex_shrink = finite_or(style.flex_shrink, 1.0).max(0.0);

    let col_gap = if style.column_gap > 0.0 {
        style.column_gap
    } else {
        style.gap
    };
    let row_gap = if style.row_gap > 0.0 {
        style.row_gap
    } else {
        style.gap
    };
    out.gap = Size {
        width: LengthPercentage::length(finite_or(col_gap, 0.0).max(0.0)),
        height: LengthPercentage::length(finite_or(row_gap, 0.0).max(0.0)),
    };
    out.grid_template_columns = translate_tracks(style.grid_template_columns());
    out.grid_template_rows = translate_tracks(style.grid_template_rows());
}

fn translate_tracks(tracks: &[GridTrack]) -> Vec<GridTemplateComponent<String>> {
    if tracks.is_empty() {
        return Vec::new();
    }
    tracks
        .iter()
        .map(|track| {
            let sizing: TrackSizingFunction = match *track {
                GridTrack::Px(px) => taffy_length(px.max(0.0)),
                GridTrack::Fr(fr) => taffy_fr(fr.max(0.0)),
                GridTrack::Auto => taffy_auto(),
            };
            GridTemplateComponent::Single(sizing)
        })
        .collect()
}

fn map_justify_content(value: JustifyContent) -> taffy::JustifyContent {
    match value {
        JustifyContent::FlexStart => taffy::JustifyContent::FLEX_START,
        JustifyContent::Center => taffy::JustifyContent::CENTER,
        JustifyContent::FlexEnd => taffy::JustifyContent::FLEX_END,
        JustifyContent::SpaceBetween => taffy::JustifyContent::SPACE_BETWEEN,
        JustifyContent::SpaceAround => taffy::JustifyContent::SPACE_AROUND,
        JustifyContent::SpaceEvenly => taffy::JustifyContent::SPACE_EVENLY,
    }
}

fn map_align_items(value: AlignItems) -> taffy::AlignItems {
    match value {
        AlignItems::Stretch => taffy::AlignItems::STRETCH,
        AlignItems::FlexStart => taffy::AlignItems::FLEX_START,
        AlignItems::Center => taffy::AlignItems::CENTER,
        AlignItems::FlexEnd => taffy::AlignItems::FLEX_END,
    }
}

fn resolve_taffy_width(
    slot: &NodeSlot,
    style: &ComputedStyle,
    viewport: Viewport,
    images: Option<&DecodedImageCache>,
    base_url: Option<&str>,
) -> Dimension {
    match style.width {
        Length::Px(px) => Dimension::length(px.max(0.0)),
        Length::Percent(pct) => Dimension::percent((pct / 100.0).max(0.0)),
        Length::Calc { px, pct } => Dimension::length((viewport.width * pct / 100.0 + px).max(0.0)),
        Length::Auto => {
            if matches!(slot.kind, NodeKind::Document) {
                Dimension::length(viewport.width.max(1.0))
            } else if let Some((w, _)) = intrinsic_media_size(slot, images, base_url) {
                Dimension::length(w)
            } else if style.display == Display::Inline && is_form_control(slot) {
                Dimension::length(DEFAULT_CONTROL_WIDTH)
            } else {
                Dimension::auto()
            }
        }
    }
}

fn resolve_taffy_height(
    slot: &NodeSlot,
    style: &ComputedStyle,
    images: Option<&DecodedImageCache>,
    base_url: Option<&str>,
) -> Dimension {
    match style.height {
        Length::Px(px) => Dimension::length(px.max(0.0)),
        Length::Percent(pct) => Dimension::percent((pct / 100.0).max(0.0)),
        Length::Calc { px, .. } => Dimension::length(px.max(0.0)),
        Length::Auto => match &slot.kind {
            NodeKind::Text(_) => Dimension::auto(),
            NodeKind::Element { .. } if intrinsic_media_size(slot, images, base_url).is_some() => {
                Dimension::length(
                    intrinsic_media_size(slot, images, base_url).map_or(0.0, |(_, h)| h),
                )
            }
            NodeKind::Element { .. } if is_form_control(slot) => {
                Dimension::length(DEFAULT_CONTROL_HEIGHT)
            }
            _ if slot.children.is_empty()
                && slot.shadow_root.is_none()
                && (style.border_width > 0.0
                    || style.background.is_some()
                    || style.background_gradient.is_some()) =>
            {
                Dimension::length(DEFAULT_TEXT_HEIGHT)
            }
            _ => Dimension::auto(),
        },
    }
}

fn map_grid_placement(placement: GridPlacement) -> taffy::Line<taffy::GridPlacement> {
    taffy::Line {
        start: map_grid_line(placement.start),
        end: map_grid_line(placement.end),
    }
}

fn map_grid_line(gl: GridLine) -> taffy::GridPlacement {
    match gl {
        GridLine::Auto => taffy::GridPlacement::Auto,
        GridLine::Line(n) => taffy_line(n),
        GridLine::Span(n) => taffy_span(n),
    }
}

fn to_lpa(len: Length) -> LengthPercentageAuto {
    match len {
        Length::Auto => LengthPercentageAuto::auto(),
        Length::Px(px) => LengthPercentageAuto::length(px),
        Length::Percent(pct) => LengthPercentageAuto::percent(pct / 100.0),
        Length::Calc { px, .. } => LengthPercentageAuto::length(px),
    }
}

pub(super) fn resolve_viewport_origin(
    style: &ComputedStyle,
    ctx: ExtractCtx,
    loc_x: f32,
    loc_y: f32,
    viewport: Viewport,
    is_open_dialog: bool,
) -> (f32, f32) {
    let scroll_x = finite_or(viewport.scroll_x, 0.0);
    let scroll_y = finite_or(viewport.scroll_y, 0.0);
    let top_px = resolve_length_px(style.top, ctx.container_h).unwrap_or(0.0);
    let left_px = resolve_length_px(style.left, ctx.container_w).unwrap_or(0.0);
    let natural_x = finite_or(ctx.origin_x + finite_or(loc_x, 0.0), 0.0);
    let natural_y = finite_or(ctx.origin_y + finite_or(loc_y, 0.0), 0.0);
    let (x, y) = match style.position {
        Position::Static if is_open_dialog => (
            scroll_x + finite_or(style.margin.left, 0.0),
            scroll_y + finite_or(style.margin.top, 0.0),
        ),
        Position::Static | Position::Absolute => (natural_x, natural_y),
        Position::Relative => (natural_x + left_px, natural_y + top_px),
        Position::Fixed => (
            scroll_x + left_px + finite_or(style.margin.left, 0.0),
            scroll_y + top_px + finite_or(style.margin.top, 0.0),
        ),
        Position::Sticky => (natural_x + left_px, natural_y.max(scroll_y + top_px)),
    };
    (finite_or(x, 0.0), finite_or(y, 0.0))
}

pub(super) fn resolve_length_px(len: Length, basis: f32) -> Option<f32> {
    let px = match len {
        Length::Auto => return None,
        Length::Px(px) => px,
        Length::Percent(pct) => finite_or(basis, 0.0) * pct / 100.0,
        Length::Calc { px, pct } => finite_or(basis, 0.0) * pct / 100.0 + px,
    };
    px.is_finite().then_some(px)
}

pub(super) fn finite_or(v: f32, fallback: f32) -> f32 {
    if v.is_finite() { v } else { fallback }
}

pub(super) fn resolve_stacking(
    slot: &NodeSlot,
    style: &ComputedStyle,
    ctx: ExtractCtx,
    is_open_dialog: bool,
) -> (HitLayer, i32) {
    let creates_top_layer = is_open_dialog || slot.attr("popover").is_some();
    let respects_z_index = style.position != Position::Static || ctx.in_flex_or_grid;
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
pub(super) fn build_child_ctx(
    style: &ComputedStyle,
    ctx: ExtractCtx,
    slot_index: u32,
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    layer: HitLayer,
    z_index: i32,
    inert: bool,
    sensitive: bool,
) -> ExtractCtx {
    let clip = if style.overflow_hidden {
        let clip_box = Rect {
            x,
            y,
            width,
            height,
        };
        Some(match ctx.clip {
            Some(parent) => parent.intersect(&clip_box).unwrap_or_default(),
            None => clip_box,
        })
    } else {
        ctx.clip
    };
    ExtractCtx {
        origin_x: x,
        origin_y: y,
        container_w: (width - style.padding.left - style.padding.right).max(0.0),
        container_h: height,
        clip,
        layer,
        z_index,
        inert,
        sensitive,
        in_flex_or_grid: matches!(style.display, Display::Flex | Display::Grid),
        parent_slot: Some(slot_index),
        offset_parent_slot: if style.position != Position::Static {
            Some(slot_index)
        } else {
            ctx.offset_parent_slot
        },
        depth: ctx.depth.saturating_add(1),
    }
}

pub(super) fn is_open_dialog_slot(slot: &NodeSlot) -> bool {
    slot.tag()
        .is_some_and(|t| t.eq_ignore_ascii_case("dialog") && slot.attr("open").is_some())
}

pub(super) fn is_form_control(slot: &NodeSlot) -> bool {
    matches!(slot.tag(), Some("button" | "input" | "textarea" | "select"))
}

pub(super) fn is_sensitive_slot(slot: &NodeSlot) -> bool {
    if slot.attr("data-axp-sensitive").is_some() {
        return true;
    }
    if let Some(ac) = slot.attr("autocomplete")
        && ac
            .split_ascii_whitespace()
            .any(|tok| tok.get(..3).is_some_and(|p| p.eq_ignore_ascii_case("cc-")))
    {
        return true;
    }
    slot.tag().is_some_and(|t| t.eq_ignore_ascii_case("input"))
        && slot
            .attr("type")
            .is_some_and(|t| t.eq_ignore_ascii_case("password"))
}

#[cfg(test)]
mod tests {
    use crate::css::compute_styles;
    use crate::dom::parse_html_chunked;

    use super::*;

    fn find_slot_by_id(dom: &SlabDom, id: &str) -> u32 {
        (0..dom.len() as u32)
            .find(|&idx| dom.get(idx).and_then(|s| s.attr("id")) == Some(id))
            .expect("slot with id")
    }

    #[test]
    fn intrinsic_video_and_audio_sizing_fast_and_taffy() {
        for container_style in ["", "display: flex; flex-direction: column;"] {
            let html = format!(
                r#"<!doctype html><html><body><div style="{container_style}">
                    <video id="v-default"></video>
                    <video id="v-sized" width="640" height="360"></video>
                    <audio id="a-hidden"></audio>
                    <audio id="a-controls" controls></audio>
                </div></body></html>"#
            );
            let dom = parse_html_chunked(&html);
            let styles = compute_styles(&dom);
            let layout = compute_layout(&dom, &styles, Viewport::default());

            let vd = layout
                .get(find_slot_by_id(&dom, "v-default"))
                .expect("v-default box");
            assert_eq!((vd.bounds.width, vd.bounds.height), (300.0, 150.0));

            let vs = layout
                .get(find_slot_by_id(&dom, "v-sized"))
                .expect("v-sized box");
            assert_eq!((vs.bounds.width, vs.bounds.height), (640.0, 360.0));

            let ah = layout
                .get(find_slot_by_id(&dom, "a-hidden"))
                .expect("a-hidden box");
            assert_eq!((ah.bounds.width, ah.bounds.height), (0.0, 0.0));

            let ac = layout
                .get(find_slot_by_id(&dom, "a-controls"))
                .expect("a-controls box");
            assert_eq!((ac.bounds.width, ac.bounds.height), (300.0, 24.0));
        }
    }

    #[test]
    fn bordered_result_cards_expand_without_overlapping_fast_and_taffy() {
        let viewport = Viewport {
            width: 480.0,
            height: 800.0,
            scroll_x: 0.0,
            scroll_y: 0.0,
        };
        for container_style in [
            "",
            "max-width: 480px;",
            "display: flex; flex-direction: column;",
        ] {
            let html = format!(
                r#"<!doctype html><html><body style="background: #f5f5f5;">
                <div class="results" style="background: #ffffff; border: 1px solid #e0e0e0; {container_style}">
                    <div id="r0" class="result" style="background: #ffffff; border: 1px solid #cccccc; padding: 12px; margin-bottom: 10px;">
                        <div id="b0" class="result__body" style="background: #fafafa; padding: 8px;">
                            <h2 id="t0" style="font-size: 24px; margin: 0;">First Search Result Heading</h2>
                            <div id="u0" style="font-size: 13px;">https://example.com/first-result</div>
                            <p id="s0" style="font-size: 14px; margin: 4px 0 0 0;">This is a multi-line search result snippet with enough words to wrap across several lines inside a 480px viewport so the card height must grow naturally.</p>
                        </div>
                    </div>
                    <div id="r1" class="result" style="background: #ffffff; border: 1px solid #cccccc; padding: 12px; margin-bottom: 10px;">
                        <div id="b1" class="result__body" style="background: #fafafa; padding: 8px;">
                            <h2 id="t1" style="font-size: 24px; margin: 0;">Second Search Result Heading</h2>
                            <div id="u1" style="font-size: 13px;">https://example.com/second-result</div>
                            <p id="s1" style="font-size: 14px; margin: 4px 0 0 0;">Another multi-line snippet verifying that consecutive bordered and backgrounded cards stack cleanly below each other with zero overlap.</p>
                        </div>
                    </div>
                    <div id="empty-box" style="border: 1px solid #cccccc; background: #eeeeee;"></div>
                </div>
                </body></html>"#
            );
            let dom = parse_html_chunked(&html);
            let styles = compute_styles(&dom);
            let layout = compute_layout(&dom, &styles, viewport);

            let r0 = layout.get(find_slot_by_id(&dom, "r0")).expect("r0 box");
            let b0 = layout.get(find_slot_by_id(&dom, "b0")).expect("b0 box");
            let t0 = layout.get(find_slot_by_id(&dom, "t0")).expect("t0 box");
            let u0 = layout.get(find_slot_by_id(&dom, "u0")).expect("u0 box");
            let s0 = layout.get(find_slot_by_id(&dom, "s0")).expect("s0 box");
            let r1 = layout.get(find_slot_by_id(&dom, "r1")).expect("r1 box");
            let empty = layout
                .get(find_slot_by_id(&dom, "empty-box"))
                .expect("empty-box");

            assert!(
                t0.bounds.height > DEFAULT_TEXT_HEIGHT,
                "24px heading should exceed DEFAULT_TEXT_HEIGHT ({container_style}): {}",
                t0.bounds.height
            );
            assert!(
                s0.bounds.height > 2.0 * DEFAULT_TEXT_HEIGHT,
                "wrapped snippet should span multiple lines ({container_style}): {}",
                s0.bounds.height
            );
            assert!(
                b0.bounds.height >= t0.bounds.height + u0.bounds.height + s0.bounds.height,
                "result__body must accommodate its children ({container_style}): body={} children={}",
                b0.bounds.height,
                t0.bounds.height + u0.bounds.height + s0.bounds.height
            );
            assert!(
                r0.bounds.height >= b0.bounds.height,
                "result card must accommodate result__body ({container_style}): r0={} b0={}",
                r0.bounds.height,
                b0.bounds.height
            );
            assert!(
                r1.bounds.y >= r0.bounds.y + r0.bounds.height,
                "consecutive result cards must not overlap ({container_style}): r1.y={} r0.bottom={}",
                r1.bounds.y,
                r0.bounds.y + r0.bounds.height
            );
            assert_eq!(empty.bounds.height, DEFAULT_TEXT_HEIGHT);
        }
    }
}
