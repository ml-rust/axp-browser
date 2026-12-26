//! Bridge translating `SlabDom` and `StyleMap` into a `taffy` Block/Flex/Grid layout tree.

use std::cell::RefCell;

use taffy::{AvailableSpace, NodeId, Size, TaffyTree};

use crate::css::{ComputedStyle, Display, Length, Position, StyleMap, Visibility};
use crate::dom::{NodeKind, NodeSlot, ShadowMode, SlabDom};
use crate::font_face::FontFaceRegistry;
use crate::images::DecodedImageCache;
use crate::shaping_metrics::VariableAxisConfig;

use super::block_fast::{compute_block_fast_layout, uses_flex_or_grid};
use super::inline_flow::{
    can_host_inline_flow, commit_inline_group_boxes, inline_phrasing_run_end, layout_inline_group,
    measure_inline_group_node, should_group_inline_run,
};
use super::taffy_style::{
    FontRefCache, cached_bundled_font, is_collapsed_select, is_open_dialog_slot, is_sensitive_slot,
    translate_style,
};
use super::text_measure::{measure_min_content_width_with_axes, measure_text_block_with_axes};
use super::tree::{BoxPaintEffects, HitLayer, LayoutBox, LayoutTree, Rect, Viewport};

pub(super) const MAX_LAYOUT_DEPTH: usize = 256;
pub(super) const DEFAULT_CONTROL_WIDTH: f32 = 120.0;
pub(super) const DEFAULT_CONTROL_HEIGHT: f32 = 24.0;
pub(super) const DEFAULT_VIDEO_WIDTH: f32 = 300.0;
pub(super) const DEFAULT_VIDEO_HEIGHT: f32 = 150.0;
pub(super) const DEFAULT_IFRAME_WIDTH: f32 = 300.0;
pub(super) const DEFAULT_IFRAME_HEIGHT: f32 = 150.0;
pub(super) const DEFAULT_AUDIO_WIDTH: f32 = 300.0;
pub(super) const DEFAULT_TEXT_HEIGHT: f32 = 20.0;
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
    pub(super) parent_box_idx: Option<usize>,
    pub(super) offset_parent_slot: Option<u32>,
    pub(super) depth: usize,
}

#[derive(Debug, Clone, Copy)]
enum TaffyNodeCtx {
    Slot(u32),
    InlineGroup(usize),
}

struct Bridge<'a, 'f> {
    dom: &'a SlabDom,
    styles: &'a StyleMap,
    images: Option<&'a DecodedImageCache>,
    base_url: Option<&'a str>,
    resolve_font: Option<LayoutFontResolver<'a, 'f>>,
    viewport: Viewport,
    taffy: TaffyTree<TaffyNodeCtx>,
    inline_groups: Vec<Vec<u32>>,
    boxes: Vec<LayoutBox>,
    next_paint_order: u32,
}

/// Optional callback resolving raw SFNT font bytes for a styled text node during layout.
pub type LayoutFontResolver<'a, 'f> = &'a dyn Fn(&ComputedStyle, &str) -> Option<&'f [u8]>;

/// Compute a paint-ordered `LayoutTree` over `dom` using `taffy` for Block, Flexbox, and Grid.
#[must_use]
pub fn compute_layout(dom: &SlabDom, styles: &StyleMap, viewport: Viewport) -> LayoutTree {
    compute_layout_with_resources(dom, styles, viewport, None, None, None)
}

/// Compute a paint-ordered `LayoutTree` over `dom`, resolving loaded `@font-face` entries
/// from `font_faces` (falling back to bundled Orlo faces) during text measurement.
#[must_use]
pub fn compute_layout_with_fonts(
    dom: &SlabDom,
    styles: &StyleMap,
    viewport: Viewport,
    font_faces: &FontFaceRegistry,
) -> LayoutTree {
    if font_faces.faces().is_empty() {
        return compute_layout_with_resources(dom, styles, viewport, None, None, None);
    }
    let resolver = |style: &ComputedStyle, text: &str| {
        let fam = style.font_family.as_deref()?;
        font_faces.resolve_family_list_for_text(
            fam,
            style.font_weight,
            style.font_italic,
            Some(text),
        )
    };
    compute_layout_with_resources(dom, styles, viewport, None, None, Some(&resolver))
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
    compute_layout_with_resources(dom, styles, viewport, images, base_url, None)
}

/// Compute a paint-ordered `LayoutTree` over `dom`, resolving intrinsic `<img>` dimensions
/// from `images` and text metrics via `resolve_font` (falling back to bundled Orlo faces).
#[must_use]
pub fn compute_layout_with_resources<'f>(
    dom: &SlabDom,
    styles: &StyleMap,
    viewport: Viewport,
    images: Option<&DecodedImageCache>,
    base_url: Option<&str>,
    resolve_font: Option<LayoutFontResolver<'_, 'f>>,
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
        return compute_block_fast_layout(
            dom,
            styles,
            safe_viewport,
            images,
            base_url,
            resolve_font,
        );
    }

    let mut bridge = Bridge {
        dom,
        styles,
        images,
        base_url,
        resolve_font,
        viewport: safe_viewport,
        taffy: TaffyTree::new(),
        inline_groups: Vec::new(),
        boxes: Vec::with_capacity(dom.len()),
        next_paint_order: 0,
    };

    let root_slot = dom.document_slot();
    let mut visiting = vec![false; dom.slot_capacity()];
    let Some(root_id) = bridge.build_node(root_slot, None, 0, &mut visiting) else {
        return LayoutTree::new(safe_viewport, Vec::new(), 0);
    };

    let available = Size {
        width: AvailableSpace::Definite(vp_w),
        height: AvailableSpace::Definite(vp_h),
    };
    let font_cache = RefCell::new(FontRefCache::new());
    let inline_groups = &bridge.inline_groups;
    let layout_res = bridge.taffy.compute_layout_with_measure(
        root_id,
        available,
        |inputs, _node_id, node_ctx, _style| {
            measure_taffy_node(
                dom,
                styles,
                resolve_font,
                &font_cache,
                inline_groups,
                inputs,
                node_ctx,
            )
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
        parent_box_idx: None,
        offset_parent_slot: None,
        depth: 0,
    };
    bridge.extract_node(root_id, root_ctx, &font_cache);

    bridge
        .boxes
        .sort_by_key(|b| (b.layer, b.z_index, b.paint_order));
    LayoutTree::new(safe_viewport, bridge.boxes, dom.len())
}

fn measure_taffy_node<'f>(
    dom: &SlabDom,
    styles: &StyleMap,
    resolve_font: Option<LayoutFontResolver<'_, 'f>>,
    font_cache: &RefCell<FontRefCache<'f>>,
    inline_groups: &[Vec<u32>],
    inputs: taffy::LayoutInput,
    node_ctx: Option<&mut TaffyNodeCtx>,
) -> taffy::LayoutOutput {
    let fallback = Size {
        width: inputs.known_dimensions.width.unwrap_or(0.0),
        height: inputs.known_dimensions.height.unwrap_or(0.0),
    };
    let Some(ctx) = node_ctx else {
        return taffy::LayoutOutput::from_outer_size(fallback);
    };
    match *ctx {
        TaffyNodeCtx::InlineGroup(group_idx) => {
            let Some(children) = inline_groups.get(group_idx) else {
                return taffy::LayoutOutput::from_outer_size(fallback);
            };
            let (w, h) =
                measure_inline_group_node(dom, styles, resolve_font, font_cache, children, inputs);
            taffy::LayoutOutput::from_outer_size(Size {
                width: inputs.known_dimensions.width.unwrap_or(w),
                height: inputs.known_dimensions.height.unwrap_or(h),
            })
        }
        TaffyNodeCtx::Slot(slot_idx) => {
            measure_text_slot(dom, styles, resolve_font, font_cache, inputs, slot_idx)
        }
    }
}

fn measure_text_slot<'f>(
    dom: &SlabDom,
    styles: &StyleMap,
    resolve_font: Option<LayoutFontResolver<'_, 'f>>,
    font_cache: &RefCell<FontRefCache<'f>>,
    inputs: taffy::LayoutInput,
    slot_idx: u32,
) -> taffy::LayoutOutput {
    let fallback = Size {
        width: inputs.known_dimensions.width.unwrap_or(0.0),
        height: inputs.known_dimensions.height.unwrap_or(0.0),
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
    let default_style = ComputedStyle::default();
    let node_style = styles.get(&slot_idx).unwrap_or(&default_style);
    let font_px = finite_or(node_style.font_size, 16.0).max(0.0);
    let axes = VariableAxisConfig::from_css(node_style.font_weight, node_style.font_stretch)
        .with_italic(node_style.font_italic)
        .with_optical_size(font_px);
    let custom_font = resolve_font
        .and_then(|resolver| resolver(node_style, text))
        .and_then(|bytes| font_cache.borrow_mut().get_or_parse(bytes));
    let font_ref = custom_font
        .as_ref()
        .or_else(|| cached_bundled_font(node_style));
    let (measured_w, measured_h) = if inputs.known_dimensions.width.is_none()
        && matches!(inputs.available_space.width, AvailableSpace::MinContent)
    {
        let min_w = measure_min_content_width_with_axes(
            font_ref,
            text,
            font_px,
            axes,
            node_style.white_space,
        );
        let (_, h) = measure_text_block_with_axes(
            font_ref,
            text,
            font_px,
            Some(min_w.max(1.0)),
            axes,
            node_style.white_space,
        );
        (min_w, h)
    } else {
        let max_w = inputs
            .known_dimensions
            .width
            .or(match inputs.available_space.width {
                AvailableSpace::Definite(w) => Some(w),
                AvailableSpace::MinContent | AvailableSpace::MaxContent => None,
            });
        measure_text_block_with_axes(font_ref, text, font_px, max_w, axes, node_style.white_space)
    };
    taffy::LayoutOutput::from_outer_size(Size {
        width: inputs.known_dimensions.width.unwrap_or(measured_w),
        height: inputs.known_dimensions.height.unwrap_or(measured_h),
    })
}

impl<'a, 'f> Bridge<'a, 'f> {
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
        if !is_collapsed_select(slot) {
            if can_host_inline_flow(self.dom, self.styles, slot_idx) {
                self.build_inline_aware_children(
                    &slot.children,
                    style.display,
                    next_depth,
                    visiting,
                    &mut child_ids,
                );
            } else {
                for &child in &slot.children {
                    if let Some(child_id) =
                        self.build_node(child, Some(style.display), next_depth, visiting)
                    {
                        child_ids.push(child_id);
                    }
                }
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
            self.taffy
                .new_leaf_with_context(taffy_style, TaffyNodeCtx::Slot(slot_idx))
        } else {
            let created = self.taffy.new_with_children(taffy_style, &child_ids);
            if let Ok(id) = created {
                let _ = self
                    .taffy
                    .set_node_context(id, Some(TaffyNodeCtx::Slot(slot_idx)));
                Ok(id)
            } else {
                created
            }
        };
        node_id.ok()
    }

    fn build_inline_aware_children(
        &mut self,
        children: &[u32],
        parent_display: Display,
        next_depth: usize,
        visiting: &mut [bool],
        child_ids: &mut Vec<NodeId>,
    ) {
        let mut i = 0usize;
        while i < children.len() {
            let j = inline_phrasing_run_end(
                self.dom,
                self.styles,
                self.images,
                self.base_url,
                children,
                i,
                next_depth,
            );
            if j > i && should_group_inline_run(self.dom, self.styles, &children[i..j]) {
                let group_idx = self.inline_groups.len();
                self.inline_groups.push(children[i..j].to_vec());
                let leaf_style = taffy::Style {
                    display: taffy::Display::Block,
                    ..Default::default()
                };
                if let Ok(id) = self
                    .taffy
                    .new_leaf_with_context(leaf_style, TaffyNodeCtx::InlineGroup(group_idx))
                {
                    child_ids.push(id);
                }
                i = j;
                continue;
            }
            if let Some(child_id) =
                self.build_node(children[i], Some(parent_display), next_depth, visiting)
            {
                child_ids.push(child_id);
            }
            i += 1;
        }
    }

    fn extract_node(
        &mut self,
        node_id: NodeId,
        ctx: ExtractCtx,
        font_cache: &RefCell<FontRefCache<'f>>,
    ) {
        if ctx.depth > MAX_LAYOUT_DEPTH {
            return;
        }
        let Some(&node_ctx) = self.taffy.get_node_context(node_id) else {
            return;
        };
        let Ok(layout) = self.taffy.layout(node_id).copied() else {
            return;
        };
        let slot_idx = match node_ctx {
            TaffyNodeCtx::InlineGroup(group_idx) => {
                self.extract_inline_group(group_idx, layout, ctx, font_cache);
                return;
            }
            TaffyNodeCtx::Slot(s) => s,
        };
        let Some(slot) = self.dom.get(slot_idx) else {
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

        let box_idx = self.boxes.len();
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

        let mut child_ctx = build_child_ctx(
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
        child_ctx.parent_box_idx = Some(box_idx);
        if let Ok(children) = self.taffy.children(node_id) {
            for child_id in children {
                self.extract_node(child_id, child_ctx, font_cache);
            }
        }
    }

    fn extract_inline_group(
        &mut self,
        group_idx: usize,
        layout: taffy::Layout,
        ctx: ExtractCtx,
        font_cache: &RefCell<FontRefCache<'f>>,
    ) {
        let Some(children) = self.inline_groups.get(group_idx) else {
            return;
        };
        let loc_x = finite_or(layout.location.x, 0.0);
        let loc_y = finite_or(layout.location.y, 0.0);
        let avail_w = finite_or(layout.size.width, 0.0);
        let max_w = (avail_w > 0.0).then_some(avail_w);
        let group = {
            let mut cache = font_cache.borrow_mut();
            layout_inline_group(
                self.dom,
                self.styles,
                self.resolve_font,
                &mut cache,
                children,
                max_w,
            )
        };
        let _ = commit_inline_group_boxes(
            self.dom,
            self.styles,
            group,
            ctx,
            loc_x,
            loc_y,
            &mut self.boxes,
            &mut self.next_paint_order,
        );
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
    let bw = finite_or(style.border_width, 0.0).max(0.0);
    ExtractCtx {
        origin_x: x,
        origin_y: y,
        container_w: (width - style.padding.left - style.padding.right - 2.0 * bw).max(0.0),
        container_h: height,
        clip,
        layer,
        z_index,
        inert,
        sensitive,
        in_flex_or_grid: matches!(style.display, Display::Flex | Display::Grid),
        parent_slot: Some(slot_index),
        parent_box_idx: None,
        offset_parent_slot: if style.position != Position::Static {
            Some(slot_index)
        } else {
            ctx.offset_parent_slot
        },
        depth: ctx.depth.saturating_add(1),
    }
}

#[cfg(test)]
mod tests {
    use skrifa::FontRef;

    use crate::css::compute_styles;
    use crate::dom::parse_html_chunked;
    use crate::fonts::resolve_bundled_orlo_font;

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

    fn count_tail_ink_pixels(frame: &crate::raster::RasterFrame, bounds: Rect) -> usize {
        let x0 = (bounds.x + bounds.width * 0.72).floor().max(0.0) as u32;
        let x1 = (bounds.x + bounds.width + 1.0)
            .ceil()
            .min(frame.width as f32) as u32;
        let y0 = bounds.y.floor().max(0.0) as u32;
        let y1 = (bounds.y + bounds.height).ceil().min(frame.height as f32) as u32;
        let mut ink = 0usize;
        for y in y0..y1 {
            for x in x0..x1 {
                let idx = ((y * frame.width + x) * 4) as usize;
                if frame.rgba[idx] < 0xE0
                    && frame.rgba[idx + 1] < 0xE0
                    && frame.rgba[idx + 2] < 0xE0
                {
                    ink += 1;
                }
            }
        }
        ink
    }

    #[test]
    fn custom_webfont_layout_widths_prevent_last_char_clipping() {
        let html = r#"<!doctype html><html><head><style>
            body { margin: 0; font-family: "WideGauge", sans-serif; font-size: 16px; background: #ffffff; color: #000000; }
            nav { display: flex; gap: 16px; padding: 8px; }
            a { display: flex; }
        </style></head><body><nav>
            <a id="l-menu">Menu</a>
            <a id="l-english">English</a>
            <a id="l-download">Download</a>
            <a id="l-results">Results</a>
            <a id="l-settings">Settings</a>
            <a id="l-go">Go</a>
        </nav></body></html>"#;
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let vp = Viewport {
            width: 800.0,
            height: 100.0,
            scroll_x: 0.0,
            scroll_y: 0.0,
        };

        let sans_font =
            FontRef::new(resolve_bundled_orlo_font(None, 400, false)).expect("bundled sans font");
        let wide_bytes = resolve_bundled_orlo_font(Some("Orlo Mono"), 700, false);
        let wide_font = FontRef::new(wide_bytes).expect("bundled wide font");
        let mut font_faces = FontFaceRegistry::new();
        assert!(font_faces.register_from_block(
            r#"font-family: "WideGauge"; src: url("https://cdn.example/wide.ttf"); font-weight: 400;"#
        ));
        assert!(font_faces.mark_loaded("WideGauge", 400, false, wide_bytes.to_vec()));

        let fallback_layout = compute_layout(&dom, &styles, vp);
        let webfont_layout = compute_layout_with_fonts(&dom, &styles, vp, &font_faces);
        let frame = crate::raster::render_rgba_with_text_font_resolver(
            &dom,
            &webfont_layout,
            &styles,
            &crate::raster::PaintContext::default(),
            |fam, weight, italic, text| {
                fam.and_then(|f| font_faces.resolve_family_list_for_text(f, weight, italic, text))
                    .or_else(|| Some(resolve_bundled_orlo_font(fam, weight, italic)))
            },
            800,
            100,
        )
        .expect("render webfont nav");

        let mut wider_count = 0usize;
        for (id, label) in [
            ("l-menu", "Menu"),
            ("l-english", "English"),
            ("l-download", "Download"),
            ("l-results", "Results"),
            ("l-settings", "Settings"),
            ("l-go", "Go"),
        ] {
            let slot = find_slot_by_id(&dom, id);
            let fb_box = fallback_layout.get(slot).expect("fallback box");
            let wf_box = webfont_layout.get(slot).expect("webfont box");
            let (sans_w, _) =
                crate::layout::measure_text_block(Some(&sans_font), label, 16.0, None);
            let (expected_w, _) =
                crate::layout::measure_text_block(Some(&wide_font), label, 16.0, None);
            assert!(
                (wf_box.bounds.width - expected_w).abs() <= 1.0,
                "{label}: layout width ({}) must match resolved font measurement ({expected_w}; sans={sans_w})",
                wf_box.bounds.width
            );
            if expected_w > sans_w {
                assert!(wf_box.bounds.width > fb_box.bounds.width);
                wider_count += 1;
            }
            let wrapped = crate::layout::wrap_text_lines(
                Some(&wide_font),
                label,
                16.0,
                f64::from(wf_box.bounds.width),
            );
            assert_eq!(wrapped, vec![label], "{label} must stay on a single line");
            assert!(
                count_tail_ink_pixels(&frame, wf_box.bounds) > 0,
                "{label}: expected last-character ink pixels"
            );
        }
        assert!(
            wider_count >= 2,
            "expected >= 2 wider labels, got {wider_count}"
        );
    }
}
