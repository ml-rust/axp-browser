//! Zero-`taffy::Style` fast-path layout for pure Block/Inline/Table documents.

use crate::css::{ComputedStyle, Display, Length, Position, StyleMap, Visibility};
use crate::dom::{NodeKind, NodeSlot, ShadowMode, SlabDom};
use crate::images::DecodedImageCache;
use crate::shaping_metrics::VariableAxisConfig;

use super::inline_flow::{
    can_host_inline_flow, commit_inline_group_boxes, inline_phrasing_run_end, layout_inline_group,
    should_group_inline_run,
};
use super::intrinsic::intrinsic_media_size;
use super::taffy_bridge::{
    DEFAULT_CONTROL_HEIGHT, DEFAULT_CONTROL_WIDTH, DEFAULT_TEXT_HEIGHT, ExtractCtx,
    LayoutFontResolver, MAX_LAYOUT_DEPTH, build_child_ctx, finite_or, resolve_length_px,
    resolve_stacking, resolve_viewport_origin, should_skip_slot,
};
use super::taffy_style::{
    FontRefCache, cached_bundled_font, is_collapsed_select, is_form_control, is_open_dialog_slot,
    is_sensitive_slot,
};
use super::text_measure::measure_text_block_with_axes;
use super::tree::{BoxPaintEffects, HitLayer, LayoutBox, LayoutTree, Rect, Viewport};

/// Return `true` when any styled node in `styles` uses Flexbox or Grid layout.
pub(super) fn uses_flex_or_grid(styles: &StyleMap) -> bool {
    styles.values().any(|s| {
        matches!(s.display, Display::Flex | Display::Grid)
            || s.min_width != Length::Auto
            || s.max_width != Length::Auto
            || s.min_height != Length::Auto
            || s.max_height != Length::Auto
    })
}

struct FastLayouter<'a, 'f> {
    dom: &'a SlabDom,
    styles: &'a StyleMap,
    images: Option<&'a DecodedImageCache>,
    base_url: Option<&'a str>,
    resolve_font: Option<LayoutFontResolver<'a, 'f>>,
    font_cache: FontRefCache<'f>,
    default_style: &'a ComputedStyle,
    viewport: Viewport,
    visiting: Vec<bool>,
    boxes: Vec<LayoutBox>,
    next_paint_order: u32,
    needs_sort: bool,
}

/// Compute a paint-ordered `LayoutTree` for documents with no Flexbox or Grid containers.
pub(super) fn compute_block_fast_layout<'f>(
    dom: &SlabDom,
    styles: &StyleMap,
    safe_viewport: Viewport,
    images: Option<&DecodedImageCache>,
    base_url: Option<&str>,
    resolve_font: Option<LayoutFontResolver<'_, 'f>>,
) -> LayoutTree {
    let default_style = ComputedStyle::default();
    let mut layouter = FastLayouter {
        dom,
        styles,
        images,
        base_url,
        resolve_font,
        font_cache: FontRefCache::new(),
        default_style: &default_style,
        viewport: safe_viewport,
        visiting: vec![false; dom.len().saturating_add(1)],
        boxes: Vec::with_capacity(dom.len()),
        next_paint_order: 0,
        needs_sort: false,
    };

    let root_ctx = ExtractCtx {
        origin_x: 0.0,
        origin_y: 0.0,
        container_w: safe_viewport.width,
        container_h: safe_viewport.height,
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

    let root_slot = dom.document_slot();
    layouter.layout_node(root_slot, root_ctx, 0.0, 0.0, None);

    if layouter.needs_sort {
        layouter
            .boxes
            .sort_by_key(|b| (b.layer, b.z_index, b.paint_order));
    }

    LayoutTree::new(safe_viewport, layouter.boxes, dom.len())
}

impl<'a> FastLayouter<'a, '_> {
    fn style_for(&self, slot_idx: u32) -> &'a ComputedStyle {
        self.styles.get(&slot_idx).unwrap_or(self.default_style)
    }

    fn enter_slot(&mut self, slot_idx: u32) -> bool {
        let idx = slot_idx as usize;
        if idx >= self.visiting.len() {
            self.visiting.resize(idx.saturating_add(1), false);
        }
        if self.visiting[idx] {
            return false;
        }
        self.visiting[idx] = true;
        true
    }

    fn leave_slot(&mut self, slot_idx: u32) {
        if let Some(flag) = self.visiting.get_mut(slot_idx as usize) {
            *flag = false;
        }
    }

    /// Lay out `slot_idx` at `(loc_x, loc_y)` relative to `ctx.origin`, returning `(width, height)`.
    fn layout_node(
        &mut self,
        slot_idx: u32,
        ctx: ExtractCtx,
        loc_x: f32,
        loc_y: f32,
        forced_width: Option<f32>,
    ) -> Option<(f32, f32)> {
        if ctx.depth > MAX_LAYOUT_DEPTH {
            return None;
        }
        let slot = self.dom.get(slot_idx)?;
        if should_skip_slot(slot, self.styles) || !self.enter_slot(slot_idx) {
            return None;
        }
        let dims = self.layout_node_inner(slot, ctx, loc_x, loc_y, forced_width);
        self.leave_slot(slot_idx);
        Some(dims)
    }

    fn layout_node_inner(
        &mut self,
        slot: &'a NodeSlot,
        ctx: ExtractCtx,
        loc_x: f32,
        loc_y: f32,
        forced_width: Option<f32>,
    ) -> (f32, f32) {
        let style = self.style_for(slot.slot_index);
        let is_open_dialog = is_open_dialog_slot(slot);
        let (layer, z_index) = resolve_stacking(slot, style, ctx, is_open_dialog);
        if layer != HitLayer::Normal || z_index != 0 {
            self.needs_sort = true;
        }
        let inert_or_disabled = ctx.inert || slot.attr("inert").is_some() || slot.disabled;
        let is_sensitive = ctx.sensitive || style.webkit_text_security || is_sensitive_slot(slot);

        let (raw_x, raw_y) =
            resolve_viewport_origin(style, ctx, loc_x, loc_y, self.viewport, is_open_dialog);
        let x = finite_or(raw_x, 0.0);
        let y = finite_or(raw_y, 0.0);

        let width = forced_width.unwrap_or_else(|| {
            resolve_fast_width(
                slot,
                style,
                ctx.container_w,
                self.viewport,
                self.images,
                self.base_url,
            )
        });
        let explicit_h = self.resolve_fast_height(slot, style, ctx.container_h, width);
        let min_h = if is_open_dialog && style.position == Position::Static {
            self.viewport.height
        } else {
            0.0
        };
        let initial_h = explicit_h.unwrap_or(0.0).max(min_h);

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
                height: initial_h,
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

        let bw = finite_or(style.border_width, 0.0).max(0.0);
        let pad_t = finite_or(style.padding.top, 0.0).max(0.0);
        let pad_b = finite_or(style.padding.bottom, 0.0).max(0.0);
        let child_container_h = explicit_h.unwrap_or(ctx.container_h);
        let mut child_ctx = build_child_ctx(
            style,
            ctx,
            slot.slot_index,
            x,
            y,
            width,
            child_container_h,
            layer,
            z_index,
            inert_or_disabled,
            is_sensitive,
        );
        child_ctx.parent_box_idx = Some(box_idx);

        let content_h = if is_collapsed_select(slot) {
            0.0
        } else if style.display == Display::TableRow {
            self.layout_table_row_children(slot, style, child_ctx, bw, pad_t)
        } else {
            self.layout_block_children(slot, style, child_ctx, bw, pad_t)
        };

        let final_h = explicit_h
            .unwrap_or_else(|| finite_or(content_h + pad_t + pad_b + 2.0 * bw, 0.0).max(0.0))
            .max(min_h);
        if let Some(entry) = self.boxes.get_mut(box_idx) {
            entry.bounds.height = final_h;
        }
        (width, final_h)
    }

    fn layout_block_children(
        &mut self,
        slot: &'a NodeSlot,
        parent_style: &ComputedStyle,
        child_ctx: ExtractCtx,
        parent_bw: f32,
        parent_pad_t: f32,
    ) -> f32 {
        let pad_l = finite_or(parent_style.padding.left, 0.0).max(0.0);
        let start_x = pad_l + parent_bw;
        let start_y = parent_pad_t + parent_bw;
        let mut cursor_y = start_y;

        if can_host_inline_flow(self.dom, self.styles, slot.slot_index) {
            let mut i = 0usize;
            while i < slot.children.len() {
                let j = inline_phrasing_run_end(
                    self.dom,
                    self.styles,
                    self.images,
                    self.base_url,
                    &slot.children,
                    i,
                    child_ctx.depth,
                );
                if j > i && should_group_inline_run(self.dom, self.styles, &slot.children[i..j]) {
                    let max_w = (child_ctx.container_w > 0.0).then_some(child_ctx.container_w);
                    let group = layout_inline_group(
                        self.dom,
                        self.styles,
                        self.resolve_font,
                        &mut self.font_cache,
                        &slot.children[i..j],
                        max_w,
                    );
                    cursor_y += commit_inline_group_boxes(
                        self.dom,
                        self.styles,
                        group,
                        child_ctx,
                        start_x,
                        cursor_y,
                        &mut self.boxes,
                        &mut self.next_paint_order,
                    );
                    i = j;
                    continue;
                }
                cursor_y = self.place_block_child(slot.children[i], child_ctx, start_x, cursor_y);
                i += 1;
            }
        } else {
            for &child_idx in &slot.children {
                cursor_y = self.place_block_child(child_idx, child_ctx, start_x, cursor_y);
            }
        }
        if let Some(sr_slot) = slot.shadow_root
            && let Some(sr) = self.dom.get(sr_slot)
            && matches!(sr.kind, NodeKind::ShadowRoot(ShadowMode::Open))
        {
            cursor_y = self.place_block_child(sr_slot, child_ctx, start_x, cursor_y);
        }

        (cursor_y - start_y).max(0.0)
    }

    fn place_block_child(
        &mut self,
        child_idx: u32,
        child_ctx: ExtractCtx,
        start_x: f32,
        cursor_y: f32,
    ) -> f32 {
        let style = self.style_for(child_idx);
        let mar_l = finite_or(style.margin.left, 0.0);
        let mar_t = finite_or(style.margin.top, 0.0);
        let mar_b = finite_or(style.margin.bottom, 0.0);
        let position = style.position;
        let left_px = resolve_length_px(style.left, child_ctx.container_w).unwrap_or(0.0);
        let top_px = resolve_length_px(style.top, child_ctx.container_h).unwrap_or(0.0);

        match position {
            Position::Absolute | Position::Fixed => {
                let _ =
                    self.layout_node(child_idx, child_ctx, left_px + mar_l, top_px + mar_t, None);
                cursor_y
            }
            Position::Static | Position::Relative | Position::Sticky => {
                if let Some((_, child_h)) = self.layout_node(
                    child_idx,
                    child_ctx,
                    start_x + mar_l,
                    cursor_y + mar_t,
                    None,
                ) {
                    cursor_y + mar_t + child_h + mar_b
                } else {
                    cursor_y
                }
            }
        }
    }

    fn layout_table_row_children(
        &mut self,
        slot: &'a NodeSlot,
        parent_style: &ComputedStyle,
        child_ctx: ExtractCtx,
        parent_bw: f32,
        parent_pad_t: f32,
    ) -> f32 {
        let pad_l = finite_or(parent_style.padding.left, 0.0).max(0.0);
        let start_x = pad_l + parent_bw;
        let start_y = parent_pad_t + parent_bw;
        let (auto_count, fixed_used) =
            self.measure_row_widths(&slot.children, child_ctx.container_w);
        let auto_cell_w = if auto_count > 0 {
            ((child_ctx.container_w - fixed_used).max(0.0)) / (auto_count as f32)
        } else {
            0.0
        };

        let mut cursor_x = start_x;
        let mut max_h = 0.0_f32;
        for &child_idx in &slot.children {
            let Some(child_slot) = self.dom.get(child_idx) else {
                continue;
            };
            if should_skip_slot(child_slot, self.styles) {
                continue;
            }
            let style = self.style_for(child_idx);
            let mar_l = finite_or(style.margin.left, 0.0);
            let mar_r = finite_or(style.margin.right, 0.0);
            let mar_t = finite_or(style.margin.top, 0.0);
            let mar_b = finite_or(style.margin.bottom, 0.0);
            let forced_w = if style.width == Length::Auto {
                Some(auto_cell_w)
            } else {
                None
            };
            if let Some((cell_w, cell_h)) = self.layout_node(
                child_idx,
                child_ctx,
                cursor_x + mar_l,
                start_y + mar_t,
                forced_w,
            ) {
                cursor_x += mar_l + cell_w + mar_r;
                max_h = max_h.max(mar_t + cell_h + mar_b);
            }
        }
        max_h
    }

    fn measure_row_widths(&self, children: &[u32], container_w: f32) -> (usize, f32) {
        let mut auto_count = 0usize;
        let mut fixed_used = 0.0_f32;
        for &child_idx in children {
            let Some(child_slot) = self.dom.get(child_idx) else {
                continue;
            };
            if should_skip_slot(child_slot, self.styles) {
                continue;
            }
            let style = self.style_for(child_idx);
            let mar_x = finite_or(style.margin.left, 0.0) + finite_or(style.margin.right, 0.0);
            match style.width {
                Length::Auto => {
                    auto_count += 1;
                    fixed_used += mar_x;
                }
                Length::Px(px) => fixed_used += px.max(0.0) + mar_x,
                Length::Percent(pct) => {
                    fixed_used += (container_w * pct / 100.0).max(0.0) + mar_x;
                }
                Length::Calc { px, pct } => {
                    fixed_used += (container_w * pct / 100.0 + px).max(0.0) + mar_x;
                }
                other => {
                    let vp = other
                        .resolve_viewport_px(self.viewport.width, self.viewport.height)
                        .unwrap_or(0.0);
                    fixed_used += vp.max(0.0) + mar_x;
                }
            }
        }
        (auto_count, fixed_used)
    }
}

fn resolve_fast_width(
    slot: &NodeSlot,
    style: &ComputedStyle,
    container_w: f32,
    viewport: Viewport,
    images: Option<&DecodedImageCache>,
    base_url: Option<&str>,
) -> f32 {
    if let Some(vp_px) = style
        .width
        .resolve_viewport_px(viewport.width, viewport.height)
    {
        return finite_or(vp_px, 0.0).max(0.0);
    }
    match style.width {
        Length::Px(px) => finite_or(px, 0.0).max(0.0),
        Length::Percent(pct) => finite_or(container_w * pct / 100.0, 0.0).max(0.0),
        Length::Calc { px, pct } => finite_or(container_w * pct / 100.0 + px, 0.0).max(0.0),
        Length::Vw(_) | Length::Vh(_) | Length::Vmin(_) | Length::Vmax(_) => 0.0,
        Length::Auto => {
            if matches!(slot.kind, NodeKind::Document) {
                viewport.width.max(1.0)
            } else if let Some((w, _)) = intrinsic_media_size(slot, images, base_url) {
                w
            } else if style.display == Display::Inline && is_form_control(slot) {
                DEFAULT_CONTROL_WIDTH
            } else {
                let mar_x = finite_or(style.margin.left, 0.0) + finite_or(style.margin.right, 0.0);
                finite_or(container_w - mar_x, 0.0).max(0.0)
            }
        }
    }
}

impl FastLayouter<'_, '_> {
    fn resolve_fast_height(
        &mut self,
        slot: &NodeSlot,
        style: &ComputedStyle,
        container_h: f32,
        avail_w: f32,
    ) -> Option<f32> {
        if let Some(vp_px) = style
            .height
            .resolve_viewport_px(self.viewport.width, self.viewport.height)
        {
            return Some(finite_or(vp_px, 0.0).max(0.0));
        }
        match style.height {
            Length::Px(px) => Some(finite_or(px, 0.0).max(0.0)),
            Length::Percent(pct) => Some(finite_or(container_h * pct / 100.0, 0.0).max(0.0)),
            Length::Calc { px, pct } => {
                Some(finite_or(container_h * pct / 100.0 + px, 0.0).max(0.0))
            }
            Length::Vw(_) | Length::Vh(_) | Length::Vmin(_) | Length::Vmax(_) => None,
            Length::Auto => match &slot.kind {
                NodeKind::Text(t) | NodeKind::CDataSection(t) if !t.trim().is_empty() => {
                    let font_px = finite_or(style.font_size, 16.0).max(0.0);
                    let max_w = (avail_w.is_finite() && avail_w > 0.0).then_some(avail_w);
                    let axes = VariableAxisConfig::from_css(style.font_weight, style.font_stretch)
                        .with_italic(style.font_italic)
                        .with_optical_size(font_px);
                    let custom_font = self
                        .resolve_font
                        .and_then(|resolver| resolver(style, t))
                        .and_then(|bytes| self.font_cache.get_or_parse(bytes));
                    let font_ref = custom_font.as_ref().or_else(|| cached_bundled_font(style));
                    let (_, measured_h) = measure_text_block_with_axes(
                        font_ref,
                        t,
                        font_px,
                        max_w,
                        axes,
                        style.white_space,
                    );
                    Some(finite_or(measured_h, 0.0).max(0.0))
                }
                NodeKind::Element { .. }
                    if intrinsic_media_size(slot, self.images, self.base_url).is_some() =>
                {
                    intrinsic_media_size(slot, self.images, self.base_url).map(|(_, h)| h)
                }
                NodeKind::Element { .. } if is_form_control(slot) => Some(DEFAULT_CONTROL_HEIGHT),
                _ if slot.children.is_empty()
                    && slot.shadow_root.is_none()
                    && (style.border_width > 0.0
                        || style.background.is_some()
                        || style.background_gradient.is_some()) =>
                {
                    Some(DEFAULT_TEXT_HEIGHT)
                }
                _ => None,
            },
        }
    }
}
