//! Bridge translating `SlabDom` and `StyleMap` into a `taffy` Block/Flex/Grid layout tree.

use std::sync::OnceLock;

use skrifa::FontRef;
use taffy::style_helpers::{line as taffy_line, span as taffy_span};
use taffy::{
    AvailableSpace, Dimension, LengthPercentage, LengthPercentageAuto, NodeId, Size, TaffyTree,
};

use crate::css::{
    AlignItems, ComputedStyle, Display, FlexDirection, FlexWrap, GridLine, GridPlacement,
    JustifyContent, Length, Position, StyleMap, Visibility,
};
use crate::dom::{NodeKind, NodeSlot, ShadowMode, SlabDom};
use crate::fonts::resolve_bundled_orlo_font;

use super::block_fast::{compute_block_fast_layout, uses_flex_or_grid};
use super::text_measure::measure_text_block;
use super::tree::{BoxPaintEffects, HitLayer, LayoutBox, LayoutTree, Rect, Viewport};

pub(super) const MAX_LAYOUT_DEPTH: usize = 256;
pub(super) const DEFAULT_CONTROL_WIDTH: f32 = 120.0;
pub(super) const DEFAULT_CONTROL_HEIGHT: f32 = 24.0;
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

pub(super) fn sanitize_font_size(font_size: f32) -> f32 {
    if font_size.is_finite() && font_size >= 0.0 {
        font_size
    } else {
        16.0
    }
}

/// Compute a paint-ordered `LayoutTree` over `dom` using `taffy` for Block, Flexbox, and Grid.
#[must_use]
pub fn compute_layout(dom: &SlabDom, styles: &StyleMap, viewport: Viewport) -> LayoutTree {
    let vp_w = finite_or(viewport.width, 1.0).max(1.0);
    let vp_h = finite_or(viewport.height, 1.0).max(1.0);
    let safe_viewport = Viewport {
        width: vp_w,
        height: vp_h,
        scroll_x: finite_or(viewport.scroll_x, 0.0),
        scroll_y: finite_or(viewport.scroll_y, 0.0),
    };

    if !uses_flex_or_grid(styles) {
        return compute_block_fast_layout(dom, styles, safe_viewport);
    }

    let mut bridge = Bridge {
        dom,
        styles,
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
            let font_px = styles
                .get(&slot_idx)
                .map_or(16.0, |s| sanitize_font_size(s.font_size));
            let max_w = inputs
                .known_dimensions
                .width
                .or(match inputs.available_space.width {
                    AvailableSpace::Definite(w) => Some(w),
                    AvailableSpace::MinContent => Some(1.0),
                    AvailableSpace::MaxContent => None,
                });
            let (measured_w, measured_h) = measure_text_block(default_font, text, font_px, max_w);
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
        if matches!(parent_display, Some(Display::Flex | Display::Grid))
            && matches!(&slot.kind, NodeKind::Text(t) if t.trim().is_empty())
        {
            return None;
        }

        let default_style = ComputedStyle::default();
        let style = self.styles.get(&slot_idx).unwrap_or(&default_style);
        let taffy_style = translate_style(slot, style, parent_display, self.viewport);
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
        NodeKind::Comment(_)
            | NodeKind::ProcessingInstruction { .. }
            | NodeKind::ShadowRoot(ShadowMode::Closed)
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
            left: to_lpa(style.left, viewport),
            right: to_lpa(style.right, viewport),
            top: to_lpa(style.top, viewport),
            bottom: to_lpa(style.bottom, viewport),
        }
    } else {
        taffy::Rect::auto()
    };

    let min_height = if is_open_dialog_slot(slot) && style.position == Position::Static {
        LengthPercentageAuto::length(finite_or(viewport.height, 0.0).max(0.0))
    } else {
        to_lpa(style.min_height, viewport)
    };

    let mut out = taffy::Style {
        display,
        position,
        inset,
        size: Size {
            width: resolve_taffy_width(slot, style, viewport),
            height: resolve_taffy_height(slot, style, viewport),
        },
        min_size: Size {
            width: to_lpa(style.min_width, viewport),
            height: min_height,
        },
        max_size: Size {
            width: to_lpa(style.max_width, viewport),
            height: to_lpa(style.max_height, viewport),
        },
        grid_column: map_grid_placement(style.grid_column),
        grid_row: map_grid_placement(style.grid_row),
        ..Default::default()
    };
    apply_box_edges(&mut out, style);
    apply_flex_grid_style(&mut out, style, parent_display, viewport);
    out
}

fn apply_box_edges(out: &mut taffy::Style, style: &ComputedStyle) {
    let bw = finite_or(style.border_width, 0.0).max(0.0);
    out.margin = taffy::Rect {
        left: margin_edge_to_lpa(style.margin.left, style.margin_auto.left),
        right: margin_edge_to_lpa(style.margin.right, style.margin_auto.right),
        top: margin_edge_to_lpa(style.margin.top, style.margin_auto.top),
        bottom: margin_edge_to_lpa(style.margin.bottom, style.margin_auto.bottom),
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
    viewport: Viewport,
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
    out.flex_basis = match style.flex_basis {
        Length::Auto => Dimension::auto(),
        Length::Px(px) => Dimension::length(px.max(0.0)),
        Length::Percent(pct) => Dimension::percent((pct / 100.0).max(0.0)),
        Length::Calc { px, .. } => Dimension::length(px.max(0.0)),
        other => Dimension::length(
            other
                .resolve_viewport_px(viewport.width, viewport.height)
                .unwrap_or(0.0)
                .max(0.0),
        ),
    };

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
    out.grid_template_columns =
        super::taffy_tracks::translate_tracks(style.grid_template_columns());
    out.grid_template_rows = super::taffy_tracks::translate_tracks(style.grid_template_rows());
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

fn resolve_taffy_width(slot: &NodeSlot, style: &ComputedStyle, viewport: Viewport) -> Dimension {
    match style.width {
        Length::Px(px) => Dimension::length(px.max(0.0)),
        Length::Percent(pct) => Dimension::percent((pct / 100.0).max(0.0)),
        Length::Calc { px, pct } => Dimension::length((viewport.width * pct / 100.0 + px).max(0.0)),
        Length::Auto => {
            if matches!(slot.kind, NodeKind::Document) {
                Dimension::length(viewport.width.max(1.0))
            } else if let Some((w, _)) = intrinsic_media_size(slot) {
                Dimension::length(w)
            } else if style.display == Display::Inline && is_form_control(slot) {
                Dimension::length(DEFAULT_CONTROL_WIDTH)
            } else {
                Dimension::auto()
            }
        }
        other => other
            .resolve_viewport_px(viewport.width, viewport.height)
            .map_or_else(Dimension::auto, |vp| Dimension::length(vp.max(0.0))),
    }
}

fn resolve_taffy_height(slot: &NodeSlot, style: &ComputedStyle, viewport: Viewport) -> Dimension {
    match style.height {
        Length::Px(px) => Dimension::length(px.max(0.0)),
        Length::Percent(pct) => Dimension::percent((pct / 100.0).max(0.0)),
        Length::Calc { px, pct: 0.0 } => Dimension::length(px.max(0.0)),
        Length::Calc { px, pct } => {
            Dimension::length((viewport.height * pct / 100.0 + px).max(0.0))
        }
        Length::Auto => match &slot.kind {
            NodeKind::Document => Dimension::length(viewport.height.max(1.0)),
            NodeKind::Text(_) | NodeKind::CDataSection(_) => Dimension::auto(),
            NodeKind::Element { .. } if intrinsic_media_size(slot).is_some() => {
                Dimension::length(intrinsic_media_size(slot).map_or(0.0, |(_, h)| h))
            }
            NodeKind::Element { .. } if is_form_control(slot) => {
                Dimension::length(DEFAULT_CONTROL_HEIGHT)
            }
            _ => Dimension::auto(),
        },
        other => other
            .resolve_viewport_px(viewport.width, viewport.height)
            .map_or_else(Dimension::auto, |vp| Dimension::length(vp.max(0.0))),
    }
}

fn margin_edge_to_lpa(px: f32, is_auto: bool) -> LengthPercentageAuto {
    if is_auto {
        LengthPercentageAuto::auto()
    } else {
        LengthPercentageAuto::length(finite_or(px, 0.0))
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

fn to_lpa(len: Length, viewport: Viewport) -> LengthPercentageAuto {
    match len {
        Length::Auto => LengthPercentageAuto::auto(),
        Length::Px(px) => LengthPercentageAuto::length(px),
        Length::Percent(pct) => LengthPercentageAuto::percent(pct / 100.0),
        Length::Calc { px, .. } => LengthPercentageAuto::length(px),
        other => other
            .resolve_viewport_px(viewport.width, viewport.height)
            .map_or_else(LengthPercentageAuto::auto, LengthPercentageAuto::length),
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
        other => other.resolve_viewport_px(finite_or(basis, 0.0), finite_or(basis, 0.0))?,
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

pub(super) fn intrinsic_media_size(slot: &NodeSlot) -> Option<(f32, f32)> {
    let tag = slot.tag()?;
    if tag.eq_ignore_ascii_case("video") || tag.eq_ignore_ascii_case("canvas") {
        let w = parse_media_dim(slot.attr("width"), DEFAULT_VIDEO_WIDTH);
        let h = parse_media_dim(slot.attr("height"), DEFAULT_VIDEO_HEIGHT);
        return Some((w, h));
    }
    if tag.eq_ignore_ascii_case("iframe") {
        let w = parse_media_dim(slot.attr("width"), DEFAULT_IFRAME_WIDTH);
        let h = parse_media_dim(slot.attr("height"), DEFAULT_IFRAME_HEIGHT);
        return Some((w, h));
    }
    if tag.eq_ignore_ascii_case("audio") {
        return if slot.attr("controls").is_some() {
            Some((DEFAULT_AUDIO_WIDTH, DEFAULT_AUDIO_HEIGHT))
        } else {
            Some((0.0, 0.0))
        };
    }
    None
}

fn parse_media_dim(raw: Option<&str>, fallback: f32) -> f32 {
    raw.and_then(|s| s.trim().parse::<f32>().ok())
        .filter(|v| v.is_finite() && *v >= 0.0)
        .unwrap_or(fallback)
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
    fn flex_auto_height_with_background_grows_to_parent_height() {
        let html = r#"<!doctype html><html><body>
            <div id="outer" style="display: flex; flex-direction: column; width: 400px; height: 300px;">
                <div id="grow" style="flex: 1; background: #1e1e1e;">
                    <div id="inner" style="width: 100%; height: 100%;"></div>
                </div>
            </div>
        </body></html>"#;
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let layout = compute_layout(&dom, &styles, Viewport::default());

        let grow = layout.get(find_slot_by_id(&dom, "grow")).expect("grow box");
        let inner = layout
            .get(find_slot_by_id(&dom, "inner"))
            .expect("inner box");
        assert_eq!(grow.bounds.height, 300.0);
        assert_eq!(inner.bounds.height, 300.0);
    }

    #[test]
    fn flex_basis_inset_right_bottom_and_margin_auto_layout() {
        let html = r#"<!doctype html><html><body>
            <div id="row" style="display: flex; width: 400px; height: 100px;">
                <div id="a" style="flex: 1; height: 20px;"></div>
                <div id="b" style="flex: 0 0 120px; height: 20px;"></div>
                <div id="c" style="width: 40px; height: 20px; margin-left: auto;"></div>
            </div>
            <div id="rel" style="position: relative; width: 300px; height: 200px;">
                <div id="abs" style="position: absolute; right: 20px; bottom: 10px; width: 50px; height: 30px;"></div>
            </div>
            <div id="flex_auto_wrap" style="display: flex; flex-direction: column; width: 400px;">
                <div id="centered" style="width: 100px; height: 20px; margin: 0 auto;"></div>
            </div>
        </body></html>"#;
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let layout = compute_layout(&dom, &styles, Viewport::default());

        let a = layout.get(find_slot_by_id(&dom, "a")).expect("a box");
        let b = layout.get(find_slot_by_id(&dom, "b")).expect("b box");
        let c = layout.get(find_slot_by_id(&dom, "c")).expect("c box");
        assert_eq!(a.bounds.width, 240.0);
        assert_eq!(b.bounds.width, 120.0);
        assert_eq!(c.bounds.x, 360.0);

        let abs = layout.get(find_slot_by_id(&dom, "abs")).expect("abs box");
        assert_eq!((abs.bounds.x, abs.bounds.y), (230.0, 260.0));

        let centered = layout
            .get(find_slot_by_id(&dom, "centered"))
            .expect("centered box");
        assert_eq!(centered.bounds.x, 150.0);
    }

    #[test]
    fn flex_column_full_height_gives_map_viewport_height() {
        let html = r#"<!doctype html><html style="height: 100%;"><head><style>
            html, body { height: 100%; margin: 0; }
            body { display: flex; flex-direction: column; }
            #header { height: 55px; }
            #map { flex-grow: 1; }
        </style></head><body>
            <div id="header"></div>
            <div id="map"></div>
        </body></html>"#;
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let layout = compute_layout(
            &dom,
            &styles,
            Viewport {
                width: 1280.0,
                height: 720.0,
                scroll_x: 0.0,
                scroll_y: 0.0,
            },
        );
        let map = layout.get(find_slot_by_id(&dom, "map")).expect("map box");
        assert!(
            map.bounds.height > 600.0,
            "expected #map height > 600, got {}",
            map.bounds.height
        );
    }

    #[test]
    fn small_font_size_text_not_clamped_to_6px_or_20px() {
        for wrapper in ["", "display: flex; flex-direction: column;"] {
            let html = format!(
                r#"<!doctype html><html><body style="margin:0;">
                    <div style="{wrapper}">
                        <span id="tiny" style="font-size: 4px;">hi</span>
                    </div>
                </body></html>"#
            );
            let dom = parse_html_chunked(&html);
            let styles = compute_styles(&dom);
            let layout = compute_layout(&dom, &styles, Viewport::default());
            let tiny_slot = find_slot_by_id(&dom, "tiny");
            let text_slot = dom
                .get(tiny_slot)
                .expect("tiny slot")
                .children
                .first()
                .copied()
                .expect("text child");
            let text_box = layout.get(text_slot).expect("text box");
            assert!(
                text_box.bounds.height > 0.0 && text_box.bounds.height < 6.0,
                "expected 4px text height < 6px, got {} (wrapper: {wrapper:?})",
                text_box.bounds.height
            );
        }
    }

    #[test]
    fn vh_flex_column_and_minmax_grid_size_absolute_editor_layer() {
        let html = r#"<!doctype html><html><head><style>
            html, body { margin: 0; padding: 0; }
            .shell { display: flex; flex-direction: column; height: 100vh; width: 100vw; }
            .bar { height: 60px; }
            .grid {
                --min-track: 100px;
                display: grid;
                width: 100%;
                height: 100%;
                grid-template-columns: minmax(var(--min-track), 1fr);
                grid-template-rows: minmax(var(--min-track), 1fr);
            }
            .cell { border: 4px solid #ccc; min-width: 0; min-height: 0; width: 100%; height: 100%; }
            .rel { position: relative; width: 100%; height: 100%; }
            .abs { position: absolute; width: 100%; height: 100%; }
        </style></head><body>
            <div id="shell" class="shell">
                <div class="bar"></div>
                <div id="grid" class="grid">
                    <div id="cell" class="cell">
                        <div class="rel">
                            <div id="editor" class="abs"></div>
                        </div>
                    </div>
                </div>
            </div>
        </body></html>"#;
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let vp = Viewport {
            width: 1280.0,
            height: 720.0,
            scroll_x: 0.0,
            scroll_y: 0.0,
        };
        let layout = compute_layout(&dom, &styles, vp);

        let shell = layout.get(find_slot_by_id(&dom, "shell")).expect("shell");
        assert!(
            (shell.bounds.width - 1280.0).abs() < 1.0,
            "expected shell width ~1280 from 100vw, got {}",
            shell.bounds.width
        );
        assert!(
            (shell.bounds.height - 720.0).abs() < 1.0,
            "expected shell height ~720 from 100vh, got {}",
            shell.bounds.height
        );

        let grid = layout.get(find_slot_by_id(&dom, "grid")).expect("grid");
        let cell = layout.get(find_slot_by_id(&dom, "cell")).expect("cell");
        let editor = layout.get(find_slot_by_id(&dom, "editor")).expect("editor");
        assert!(
            editor.bounds.width > 1200.0,
            "expected editor width > 1200 from minmax(100px, 1fr), got {} (grid={:?}, cell={:?})",
            editor.bounds.width,
            grid.bounds,
            cell.bounds
        );
        assert!(
            editor.bounds.height > 600.0,
            "expected editor height > 600 from 100vh + minmax(100px, 1fr), got {} (grid={:?}, cell={:?})",
            editor.bounds.height,
            grid.bounds,
            cell.bounds
        );
    }
}
