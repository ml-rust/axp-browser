//! Inline formatting context (IFC) for flowing mixed text and inline phrasing elements.

use std::collections::HashMap;

use skrifa::FontRef;

use crate::css::{Color, ComputedStyle, Display, Length, Position, StyleMap, WhiteSpace};
use crate::dom::{NodeKind, SlabDom};
use crate::images::DecodedImageCache;
use crate::shaping_metrics::VariableAxisConfig;

use super::intrinsic::intrinsic_media_size;
use super::taffy_bridge::{
    ExtractCtx, LayoutFontResolver, MAX_LAYOUT_DEPTH, finite_or, should_skip_slot,
};
use super::taffy_style::{
    FontRefCache, cached_bundled_font, is_collapsed_select, is_form_control, is_sensitive_slot,
};
use super::text_measure::{line_height_px, measure_line_width, normalize_whitespace};
use super::tree::{InlineRun, LayoutBox, Rect};

/// Find the end index `j` of a maximal contiguous inline-phrasing run starting at `start`.
pub(super) fn inline_phrasing_run_end(
    dom: &SlabDom,
    styles: &StyleMap,
    images: Option<&DecodedImageCache>,
    base_url: Option<&str>,
    children: &[u32],
    start: usize,
    depth: usize,
) -> usize {
    let mut j = start;
    while j < children.len()
        && is_inline_phrasing_subtree(dom, styles, images, base_url, children[j], depth)
    {
        j += 1;
    }
    j
}

/// Emit shifted `InlineRun`s onto the parent `LayoutBox` and push hit-testable `LayoutBox`es
/// for each inline element in `group`.
#[allow(clippy::too_many_arguments)]
pub(super) fn commit_inline_group_boxes(
    dom: &SlabDom,
    styles: &StyleMap,
    mut group: InlineGroupLayout,
    ctx: ExtractCtx,
    offset_x: f32,
    offset_y: f32,
    boxes: &mut Vec<LayoutBox>,
    next_paint_order: &mut u32,
) -> f32 {
    for run in &mut group.runs {
        run.x += offset_x;
        run.y += offset_y;
    }
    if let Some(parent_idx) = ctx.parent_box_idx
        && let Some(parent_box) = boxes.get_mut(parent_idx)
    {
        parent_box.push_inline_runs(group.runs);
    }
    let default_style = ComputedStyle::default();
    for (elem_slot, rel_rect) in group.elem_bounds {
        let Some(slot) = dom.get(elem_slot) else {
            continue;
        };
        let style = styles.get(&elem_slot).unwrap_or(&default_style);
        let paint_order = *next_paint_order;
        *next_paint_order = next_paint_order.saturating_add(1);
        boxes.push(LayoutBox {
            slot_index: slot.slot_index,
            slot_generation: slot.generation,
            parent_slot: ctx.parent_slot,
            offset_parent_slot: ctx.offset_parent_slot,
            bounds: Rect {
                x: finite_or(ctx.origin_x + offset_x + rel_rect.x, 0.0),
                y: finite_or(ctx.origin_y + offset_y + rel_rect.y, 0.0),
                width: rel_rect.width,
                height: rel_rect.height,
            },
            clip_rect: ctx.clip,
            layer: ctx.layer,
            z_index: ctx.z_index,
            paint_order,
            visible: style.visibility == crate::css::Visibility::Visible,
            pointer_events_none: style.pointer_events_none,
            is_text: false,
            inert_or_disabled: ctx.inert || slot.attr("inert").is_some() || slot.disabled,
            is_sensitive: ctx.sensitive,
            is_sticky: false,
            is_fixed: false,
            background: None,
            color: style.color,
            border_color: style.border_color,
            border_width: style.border_width,
            border_radius: style.border_radius,
            font_size: style.font_size,
            opacity: style.opacity,
            effects: None,
        });
    }
    group.height
}

/// Subpixel tolerance applied during inline line wrapping.
const INLINE_WRAP_EPSILON: f32 = 1.0;

/// Return `true` when `parent_slot` can host an inline formatting context for its children.
pub(super) fn can_host_inline_flow(dom: &SlabDom, styles: &StyleMap, parent_slot: u32) -> bool {
    let Some(slot) = dom.get(parent_slot) else {
        return false;
    };
    if matches!(slot.kind, NodeKind::Document) || is_collapsed_select(slot) {
        return false;
    }
    let display = styles
        .get(&parent_slot)
        .map_or(Display::Block, |s| s.display);
    !matches!(
        display,
        Display::Flex | Display::Grid | Display::Table | Display::TableRow | Display::None
    )
}

/// Return `true` when `slot_idx` and all its non-skipped descendants are inline phrasing content.
pub(super) fn is_inline_phrasing_subtree(
    dom: &SlabDom,
    styles: &StyleMap,
    images: Option<&DecodedImageCache>,
    base_url: Option<&str>,
    slot_idx: u32,
    depth: usize,
) -> bool {
    if depth > MAX_LAYOUT_DEPTH {
        return false;
    }
    let Some(slot) = dom.get(slot_idx) else {
        return false;
    };
    if should_skip_slot(slot, styles) {
        return true;
    }
    match &slot.kind {
        NodeKind::Text(_) => true,
        NodeKind::Element { tag } => {
            if tag.eq_ignore_ascii_case("br") {
                return true;
            }
            let default_style = ComputedStyle::default();
            let style = styles.get(&slot_idx).unwrap_or(&default_style);
            if style.display != Display::Inline
                || !matches!(style.position, Position::Static | Position::Relative)
                || is_form_control(slot)
                || intrinsic_media_size(slot, images, base_url).is_some()
                || slot.shadow_root.is_some()
                || is_sensitive_slot(slot)
                || style.webkit_text_security
                || style.width != Length::Auto
                || style.height != Length::Auto
            {
                return false;
            }
            slot.children.iter().all(|&child| {
                is_inline_phrasing_subtree(dom, styles, images, base_url, child, depth + 1)
            })
        }
        _ => false,
    }
}

/// Return `true` when a contiguous slice of inline-phrasing `children` should be grouped
/// into a flowing inline paragraph rather than laid out as individual blocks.
pub(super) fn should_group_inline_run(dom: &SlabDom, styles: &StyleMap, children: &[u32]) -> bool {
    let mut inline_elems = 0usize;
    let mut leaf_segments = 0usize;
    let mut has_br = false;
    count_inline_pieces(
        dom,
        styles,
        children,
        0,
        &mut inline_elems,
        &mut leaf_segments,
        &mut has_br,
    );
    (inline_elems > 0 && leaf_segments >= 2) || (has_br && leaf_segments >= 1)
}

fn count_inline_pieces(
    dom: &SlabDom,
    styles: &StyleMap,
    children: &[u32],
    depth: usize,
    inline_elems: &mut usize,
    leaf_segments: &mut usize,
    has_br: &mut bool,
) {
    if depth > MAX_LAYOUT_DEPTH {
        return;
    }
    for &child_idx in children {
        let Some(slot) = dom.get(child_idx) else {
            continue;
        };
        if should_skip_slot(slot, styles) {
            continue;
        }
        match &slot.kind {
            NodeKind::Text(t) => {
                if !t.trim().is_empty() {
                    *leaf_segments += 1;
                }
            }
            NodeKind::Element { tag } => {
                *inline_elems += 1;
                if tag.eq_ignore_ascii_case("br") {
                    *has_br = true;
                } else {
                    count_inline_pieces(
                        dom,
                        styles,
                        &slot.children,
                        depth + 1,
                        inline_elems,
                        leaf_segments,
                        has_br,
                    );
                }
            }
            _ => {}
        }
    }
}

/// Computed inline formatting context output relative to `(0.0, 0.0)`.
pub(super) struct InlineGroupLayout {
    pub(super) runs: Vec<InlineRun>,
    pub(super) elem_bounds: Vec<(u32, Rect)>,
    pub(super) width: f32,
    pub(super) height: f32,
}

struct FlatTextPiece {
    slot_index: u32,
    ancestors: Vec<u32>,
    text: String,
    background: Option<Color>,
    color: Option<Color>,
    font_size: f32,
    font_weight: u16,
    font_italic: bool,
    font_stretch: f32,
    white_space: WhiteSpace,
    opacity: f32,
}

enum FlatPiece {
    Text(FlatTextPiece),
    Break { line_h: f32 },
}

fn flatten_inline_children(dom: &SlabDom, styles: &StyleMap, children: &[u32]) -> Vec<FlatPiece> {
    let mut raw = Vec::new();
    let mut ancestors = Vec::new();
    flatten_recursive(dom, styles, children, None, 0, &mut ancestors, &mut raw);
    collapse_boundary_spaces(&mut raw);
    raw
}

fn flatten_recursive(
    dom: &SlabDom,
    styles: &StyleMap,
    children: &[u32],
    inherited_bg: Option<Color>,
    depth: usize,
    ancestors: &mut Vec<u32>,
    out: &mut Vec<FlatPiece>,
) {
    if depth > MAX_LAYOUT_DEPTH {
        return;
    }
    let default_style = ComputedStyle::default();
    for &child_idx in children {
        let Some(slot) = dom.get(child_idx) else {
            continue;
        };
        if should_skip_slot(slot, styles) {
            continue;
        }
        let style = styles.get(&child_idx).unwrap_or(&default_style);
        match &slot.kind {
            NodeKind::Text(raw_text) => {
                let norm = normalize_whitespace(raw_text, style.white_space, false);
                if norm.is_empty() {
                    continue;
                }
                out.push(FlatPiece::Text(FlatTextPiece {
                    slot_index: child_idx,
                    ancestors: ancestors.clone(),
                    text: norm,
                    background: inherited_bg,
                    color: style.color,
                    font_size: finite_or(style.font_size, 16.0).max(6.0),
                    font_weight: style.font_weight,
                    font_italic: style.font_italic,
                    font_stretch: style.font_stretch,
                    white_space: style.white_space,
                    opacity: style.opacity,
                }));
            }
            NodeKind::Element { tag } => {
                if tag.eq_ignore_ascii_case("br") {
                    let font_px = finite_or(style.font_size, 16.0).max(6.0);
                    let axes = VariableAxisConfig::from_css(style.font_weight, style.font_stretch)
                        .with_italic(style.font_italic)
                        .with_optical_size(font_px);
                    let lh = line_height_px(cached_bundled_font(style), font_px, axes);
                    out.push(FlatPiece::Break { line_h: lh });
                } else {
                    let bg = style.background.or(inherited_bg);
                    ancestors.push(child_idx);
                    flatten_recursive(dom, styles, &slot.children, bg, depth + 1, ancestors, out);
                    let _ = ancestors.pop();
                }
            }
            _ => {}
        }
    }
}

fn collapse_boundary_spaces(pieces: &mut Vec<FlatPiece>) {
    let mut prev_ended_space = true;
    for piece in pieces.iter_mut() {
        match piece {
            FlatPiece::Break { .. } => {
                prev_ended_space = true;
            }
            FlatPiece::Text(t) => {
                if matches!(t.white_space, WhiteSpace::Normal | WhiteSpace::NoWrap) {
                    if prev_ended_space && t.text.starts_with(' ') {
                        t.text = t.text.trim_start_matches(' ').to_owned();
                    }
                    if !t.text.is_empty() {
                        prev_ended_space = t.text.ends_with(' ');
                    }
                } else if !t.text.is_empty() {
                    prev_ended_space = t.text.ends_with('\n');
                }
            }
        }
    }
    while let Some(FlatPiece::Text(last)) = pieces.last_mut() {
        if matches!(last.white_space, WhiteSpace::Normal | WhiteSpace::NoWrap) {
            let trimmed = last.text.trim_end_matches(' ');
            if trimmed.is_empty() {
                let _ = pieces.pop();
                continue;
            }
            if trimmed.len() != last.text.len() {
                last.text = trimmed.to_owned();
            }
        }
        break;
    }
    pieces.retain(|p| !matches!(p, FlatPiece::Text(t) if t.text.is_empty()));
}

/// Measure an inline group node for Taffy layout (`MinContent`, `Definite`, or `MaxContent`).
pub(super) fn measure_inline_group_node<'f>(
    dom: &SlabDom,
    styles: &StyleMap,
    resolve_font: Option<LayoutFontResolver<'_, 'f>>,
    font_cache: &std::cell::RefCell<FontRefCache<'f>>,
    children: &[u32],
    inputs: taffy::LayoutInput,
) -> (f32, f32) {
    let mut cache = font_cache.borrow_mut();
    let pieces = flatten_inline_children(dom, styles, children);
    if inputs.known_dimensions.width.is_none()
        && matches!(
            inputs.available_space.width,
            taffy::AvailableSpace::MinContent
        )
    {
        let min_w = measure_pieces_min_content(&pieces, styles, resolve_font, &mut cache);
        let res = layout_inline_pieces(
            &pieces,
            styles,
            resolve_font,
            &mut cache,
            Some(min_w.max(1.0)),
        );
        return (min_w, res.height);
    }
    let max_w = inputs
        .known_dimensions
        .width
        .or(match inputs.available_space.width {
            taffy::AvailableSpace::Definite(w) => Some(w),
            taffy::AvailableSpace::MinContent | taffy::AvailableSpace::MaxContent => None,
        });
    let res = layout_inline_pieces(&pieces, styles, resolve_font, &mut cache, max_w);
    (res.width, res.height)
}

/// Compute `min-content` width for flattened inline pieces (widest unbreakable word).
fn measure_pieces_min_content<'f>(
    pieces: &[FlatPiece],
    styles: &StyleMap,
    resolve_font: Option<LayoutFontResolver<'_, 'f>>,
    font_cache: &mut FontRefCache<'f>,
) -> f32 {
    let default_style = ComputedStyle::default();
    let mut max_w = 0.0_f32;
    for piece in pieces {
        let FlatPiece::Text(t) = piece else {
            continue;
        };
        let style = styles.get(&t.slot_index).unwrap_or(&default_style);
        let axes = VariableAxisConfig::from_css(t.font_weight, t.font_stretch)
            .with_italic(t.font_italic)
            .with_optical_size(t.font_size);
        let custom_font = resolve_font
            .and_then(|r| r(style, &t.text))
            .and_then(|b| font_cache.get_or_parse(b));
        let font_ref = custom_font.as_ref().or_else(|| cached_bundled_font(style));
        let piece_w = if t.white_space == WhiteSpace::NoWrap {
            measure_line_width(font_ref, &t.text, t.font_size, axes)
        } else {
            t.text
                .split_whitespace()
                .map(|w| measure_line_width(font_ref, w, t.font_size, axes))
                .fold(0.0_f32, f32::max)
        };
        max_w = max_w.max(piece_w);
    }
    if max_w > 0.0 {
        (max_w + 0.5).ceil()
    } else {
        0.0
    }
}

struct PendingRun<'f> {
    run: InlineRun,
    ancestors: Vec<u32>,
    font: Option<FontRef<'f>>,
}

struct LineBuilder<'f> {
    runs: Vec<InlineRun>,
    line_runs: Vec<PendingRun<'f>>,
    elem_bounds: Vec<(u32, Rect)>,
    elem_index: HashMap<u32, usize>,
    cursor_x: f32,
    line_y: f32,
    line_h: f32,
    max_line_w: f32,
}

impl<'f> LineBuilder<'f> {
    fn new() -> Self {
        Self {
            runs: Vec::new(),
            line_runs: Vec::new(),
            elem_bounds: Vec::new(),
            elem_index: HashMap::new(),
            cursor_x: 0.0,
            line_y: 0.0,
            line_h: 0.0,
            max_line_w: 0.0,
        }
    }

    fn flush_line(&mut self, min_height: f32) {
        if let Some(pending) = self.line_runs.last_mut()
            && pending.run.text.ends_with(' ')
        {
            let trimmed = pending.run.text.trim_end_matches(' ');
            if trimmed.is_empty() {
                self.cursor_x = pending.run.x.max(0.0);
                let _ = self.line_runs.pop();
            } else {
                let axes =
                    VariableAxisConfig::from_css(pending.run.font_weight, pending.run.font_stretch)
                        .with_italic(pending.run.font_italic)
                        .with_optical_size(pending.run.font_size);
                let new_w =
                    measure_line_width(pending.font.as_ref(), trimmed, pending.run.font_size, axes);
                pending.run.width = new_w;
                pending.run.text = trimmed.to_owned();
                self.cursor_x = (pending.run.x + new_w).max(0.0);
            }
        }
        let h = self.line_h.max(min_height);
        for PendingRun {
            mut run, ancestors, ..
        } in self.line_runs.drain(..)
        {
            run.y = self.line_y;
            run.height = h;
            let run_rect = Rect {
                x: run.x,
                y: run.y,
                width: run.width,
                height: run.height,
            };
            for anc in ancestors {
                record_elem_rect(&mut self.elem_bounds, &mut self.elem_index, anc, run_rect);
            }
            self.runs.push(run);
        }
        self.max_line_w = self.max_line_w.max(self.cursor_x);
        self.line_y += h;
        self.cursor_x = 0.0;
        self.line_h = 0.0;
    }

    fn push_segment(
        &mut self,
        piece: &FlatTextPiece,
        font_ref: Option<&FontRef<'f>>,
        seg: &str,
        seg_w: f32,
        seg_h: f32,
    ) {
        if seg.is_empty() {
            return;
        }
        self.line_h = self.line_h.max(seg_h);
        if let Some(pending) = self.line_runs.last_mut()
            && pending.run.slot_index == piece.slot_index
        {
            pending.run.text.push_str(seg);
            pending.run.width += seg_w;
        } else {
            self.line_runs.push(PendingRun {
                run: InlineRun {
                    slot_index: piece.slot_index,
                    text: seg.to_owned(),
                    x: self.cursor_x,
                    y: self.line_y,
                    width: seg_w,
                    height: seg_h,
                    background: piece.background,
                    color: piece.color,
                    font_size: piece.font_size,
                    font_weight: piece.font_weight,
                    font_italic: piece.font_italic,
                    font_stretch: piece.font_stretch,
                    opacity: piece.opacity,
                },
                ancestors: piece.ancestors.clone(),
                font: font_ref.cloned(),
            });
        }
        self.cursor_x += seg_w;
    }
}

fn record_elem_rect(
    bounds: &mut Vec<(u32, Rect)>,
    index: &mut HashMap<u32, usize>,
    slot_idx: u32,
    r: Rect,
) {
    if let Some(&idx) = index.get(&slot_idx)
        && let Some((_, existing)) = bounds.get_mut(idx)
    {
        let x0 = existing.x.min(r.x);
        let y0 = existing.y.min(r.y);
        let x1 = (existing.x + existing.width).max(r.x + r.width);
        let y1 = (existing.y + existing.height).max(r.y + r.height);
        *existing = Rect {
            x: x0,
            y: y0,
            width: (x1 - x0).max(0.0),
            height: (y1 - y0).max(0.0),
        };
    } else {
        let idx = bounds.len();
        bounds.push((slot_idx, r));
        index.insert(slot_idx, idx);
    }
}

/// Lay out a contiguous inline-phrasing group within optional `max_width`.
pub(super) fn layout_inline_group<'f>(
    dom: &SlabDom,
    styles: &StyleMap,
    resolve_font: Option<LayoutFontResolver<'_, 'f>>,
    font_cache: &mut FontRefCache<'f>,
    children: &[u32],
    max_width: Option<f32>,
) -> InlineGroupLayout {
    let pieces = flatten_inline_children(dom, styles, children);
    layout_inline_pieces(&pieces, styles, resolve_font, font_cache, max_width)
}

fn layout_inline_pieces<'f>(
    pieces: &[FlatPiece],
    styles: &StyleMap,
    resolve_font: Option<LayoutFontResolver<'_, 'f>>,
    font_cache: &mut FontRefCache<'f>,
    max_width: Option<f32>,
) -> InlineGroupLayout {
    if pieces.is_empty() {
        return InlineGroupLayout {
            runs: Vec::new(),
            elem_bounds: Vec::new(),
            width: 0.0,
            height: 0.0,
        };
    }
    let effective_max = match max_width {
        Some(w) if w.is_finite() && w > 0.0 => w + INLINE_WRAP_EPSILON,
        _ => f32::INFINITY,
    };
    let default_style = ComputedStyle::default();
    let mut builder = LineBuilder::new();

    for piece in pieces {
        match piece {
            FlatPiece::Break { line_h } => builder.flush_line(*line_h),
            FlatPiece::Text(t) => {
                let style = styles.get(&t.slot_index).unwrap_or(&default_style);
                let axes = VariableAxisConfig::from_css(t.font_weight, t.font_stretch)
                    .with_italic(t.font_italic)
                    .with_optical_size(t.font_size);
                let custom_font = resolve_font
                    .and_then(|r| r(style, &t.text))
                    .and_then(|b| font_cache.get_or_parse(b));
                let font_ref: Option<FontRef<'f>> =
                    custom_font.or_else(|| cached_bundled_font(style).cloned());
                place_text_piece(&mut builder, t, font_ref.as_ref(), axes, effective_max);
            }
        }
    }
    if !builder.line_runs.is_empty() {
        builder.flush_line(0.0);
    }
    let width = if builder.max_line_w > 0.0 {
        (builder.max_line_w + 0.5).ceil()
    } else {
        0.0
    };
    InlineGroupLayout {
        runs: builder.runs,
        elem_bounds: builder.elem_bounds,
        width,
        height: builder.line_y,
    }
}

fn place_text_piece<'f>(
    builder: &mut LineBuilder<'f>,
    piece: &FlatTextPiece,
    font_ref: Option<&FontRef<'f>>,
    axes: VariableAxisConfig,
    effective_max: f32,
) {
    let lh = line_height_px(font_ref, piece.font_size, axes);
    let no_wrap = matches!(piece.white_space, WhiteSpace::NoWrap | WhiteSpace::Pre);
    let mut first_line = true;
    for raw_para in piece.text.split('\n') {
        if !first_line {
            builder.flush_line(lh);
        }
        first_line = false;
        if raw_para.is_empty() {
            continue;
        }
        if no_wrap || !effective_max.is_finite() {
            let w = measure_line_width(font_ref, raw_para, piece.font_size, axes);
            builder.push_segment(piece, font_ref, raw_para, w, lh);
            continue;
        }
        place_wrapped_tokens(builder, piece, raw_para, font_ref, axes, lh, effective_max);
    }
}

fn place_wrapped_tokens<'f>(
    builder: &mut LineBuilder<'f>,
    piece: &FlatTextPiece,
    para: &str,
    font_ref: Option<&FontRef<'f>>,
    axes: VariableAxisConfig,
    lh: f32,
    effective_max: f32,
) {
    let bytes = para.as_bytes();
    let mut idx = 0usize;
    while idx < bytes.len() {
        let start = idx;
        let is_ws = bytes[idx].is_ascii_whitespace();
        while idx < bytes.len() && bytes[idx].is_ascii_whitespace() == is_ws {
            idx += 1;
        }
        let token = &para[start..idx];
        if is_ws && builder.cursor_x == 0.0 {
            continue;
        }
        let tok_w = measure_line_width(font_ref, token, piece.font_size, axes);
        if is_ws {
            builder.push_segment(piece, font_ref, token, tok_w, lh);
            continue;
        }
        if builder.cursor_x > 0.0 && builder.cursor_x + tok_w > effective_max {
            builder.flush_line(lh);
        }
        if tok_w > effective_max && builder.cursor_x == 0.0 {
            place_split_word(builder, piece, token, font_ref, axes, lh, effective_max);
        } else {
            builder.push_segment(piece, font_ref, token, tok_w, lh);
        }
    }
}

fn place_split_word<'f>(
    builder: &mut LineBuilder<'f>,
    piece: &FlatTextPiece,
    word: &str,
    font_ref: Option<&FontRef<'f>>,
    axes: VariableAxisConfig,
    lh: f32,
    effective_max: f32,
) {
    let mut start = 0usize;
    let char_ends: Vec<usize> = word
        .char_indices()
        .map(|(i, ch)| i + ch.len_utf8())
        .collect();
    let mut ci = 0usize;
    while ci < char_ends.len() {
        let mut best_ci = ci;
        let mut best_w =
            measure_line_width(font_ref, &word[start..char_ends[ci]], piece.font_size, axes);
        if best_w <= effective_max && ci + 1 < char_ends.len() {
            let mut lo = ci + 1;
            let mut hi = char_ends.len() - 1;
            while lo <= hi {
                let mid = lo + (hi - lo) / 2;
                let cand_w = measure_line_width(
                    font_ref,
                    &word[start..char_ends[mid]],
                    piece.font_size,
                    axes,
                );
                if cand_w <= effective_max {
                    best_ci = mid;
                    best_w = cand_w;
                    lo = mid + 1;
                } else if let Some(next_hi) = mid.checked_sub(1) {
                    hi = next_hi;
                } else {
                    break;
                }
            }
        }
        let best_end = char_ends[best_ci];
        builder.push_segment(piece, font_ref, &word[start..best_end], best_w, lh);
        start = best_end;
        ci = best_ci + 1;
        if ci < char_ends.len() {
            builder.flush_line(lh);
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::css::compute_styles;
    use crate::dom::parse_html_chunked;
    use crate::layout::{Viewport, compute_layout};

    fn find_slot_by_id(dom: &crate::dom::SlabDom, id: &str) -> u32 {
        (0..dom.len() as u32)
            .find(|&idx| dom.get(idx).and_then(|s| s.attr("id")) == Some(id))
            .expect("slot with id")
    }

    #[test]
    fn inline_phrasing_elements_flow_on_same_line_fast_and_taffy() {
        let vp = Viewport {
            width: 800.0,
            height: 400.0,
            scroll_x: 0.0,
            scroll_y: 0.0,
        };
        for wrapper_style in ["", "max-width: 800px;"] {
            let html = format!(
                r#"<!doctype html><html><body><div style="{wrapper_style}">
                    <a id="snip" style="display: block;"><b>Test</b> your internet speed and simple Internet speed <b>test</b> will estimate it.</a>
                </div></body></html>"#
            );
            let dom = parse_html_chunked(&html);
            let styles = compute_styles(&dom);
            let layout = compute_layout(&dom, &styles, vp);

            let snip = layout.get(find_slot_by_id(&dom, "snip")).expect("snip box");
            let runs = snip.inline_runs();
            assert!(
                runs.len() >= 4,
                "expected >= 4 styled inline runs ({wrapper_style}), got {}",
                runs.len()
            );
            let first_y = runs[0].y;
            assert!(
                runs.iter().all(|r| (r.y - first_y).abs() < 0.01),
                "all runs should stay on one line at 800px ({wrapper_style}): {runs:?}"
            );
            assert_eq!(runs[0].text, "Test");
            assert_eq!(runs[0].font_weight, 700);
            assert!(runs[1].x >= runs[0].x + runs[0].width - 0.5);
            assert_eq!(runs[1].font_weight, 400);
            assert!(
                runs.iter()
                    .any(|r| r.text == "test" && r.font_weight == 700),
                "second <b>test</b> run must keep bold weight ({wrapper_style})"
            );
        }
    }

    #[test]
    fn collapsed_select_sizes_single_line_while_multiple_keeps_options() {
        let vp = Viewport::default();
        for wrapper_style in ["", "max-width: 600px;"] {
            let html = format!(
                r#"<!doctype html><html><body><div style="{wrapper_style}">
                    <select id="single"><option>All Regions</option><option>Argentina</option><option>Australia</option></select>
                    <select id="multi" multiple><option id="mopt">One</option><option>Two</option></select>
                </div></body></html>"#
            );
            let dom = parse_html_chunked(&html);
            let styles = compute_styles(&dom);
            let layout = compute_layout(&dom, &styles, vp);

            let single = layout
                .get(find_slot_by_id(&dom, "single"))
                .expect("single select");
            assert_eq!(
                single.bounds.height, 24.0,
                "collapsed select must be single-line ({wrapper_style})"
            );
            assert!(
                layout.get(find_slot_by_id(&dom, "mopt")).is_some(),
                "<select multiple> must still lay out <option> children ({wrapper_style})"
            );
        }
    }

    #[test]
    fn ddg_result_title_relative_em_font_size_fits_without_clipping() {
        let html = r#"<!doctype html><html><head><style>
            body { font-size: 81.25%; margin: 0; }
            .results { max-width: 590px; }
            .result__title { font-size: 1.35em; overflow: hidden; white-space: nowrap; text-overflow: ellipsis; margin: 0; }
            .result__a { display: inline-block; max-width: 100%; }
        </style></head><body><div class="results">
            <h2 id="title" class="result__title"><a id="link" class="result__a">Speedtest by Ookla - The Global Broadband Speed Test</a></h2>
        </div></body></html>"#;
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let title_slot = find_slot_by_id(&dom, "title");
        let title_style = styles.get(&title_slot).expect("title style");
        assert!(
            (title_style.font_size - 17.55).abs() < 0.1,
            "expected 1.35em of 81.25% (13px) = 17.55px, got {}",
            title_style.font_size
        );
        assert!(title_style.text_overflow_ellipsis);

        let vp = Viewport {
            width: 1280.0,
            height: 720.0,
            scroll_x: 0.0,
            scroll_y: 0.0,
        };
        let layout = compute_layout(&dom, &styles, vp);
        let title_box = layout.get(title_slot).expect("title box");
        let link_box = layout.get(find_slot_by_id(&dom, "link")).expect("link box");
        assert!(
            link_box.bounds.width <= title_box.bounds.width + 1.0,
            "title link ({}) must fit inside title box ({}) without right-clipping",
            link_box.bounds.width,
            title_box.bounds.width
        );
    }

    #[test]
    fn place_split_word_binary_search_splits_long_word_accurately() {
        use super::{FontRefCache, INLINE_WRAP_EPSILON, layout_inline_group};

        let word = "supercalifragilisticexpialidocious_über_straße_1234567890";
        let html =
            format!(r#"<!doctype html><html><body><p id="p"><b>{word}</b></p></body></html>"#);
        let dom = parse_html_chunked(&html);
        let styles = compute_styles(&dom);
        let p_slot = find_slot_by_id(&dom, "p");
        let children = dom.get(p_slot).expect("p slot").children.clone();
        let mut cache = FontRefCache::new();
        let max_w = 80.0_f32;
        let group = layout_inline_group(&dom, &styles, None, &mut cache, &children, Some(max_w));

        assert!(
            group.runs.len() >= 3,
            "expected overflowing word to split across >= 3 lines, got {}",
            group.runs.len()
        );
        let reconstructed: String = group.runs.iter().map(|r| r.text.as_str()).collect();
        assert_eq!(reconstructed, word);
        for run in &group.runs {
            assert!(
                run.width <= max_w + INLINE_WRAP_EPSILON + 0.01 || run.text.chars().count() == 1,
                "split run {:?} width {} exceeded max {}",
                run.text,
                run.width,
                max_w + INLINE_WRAP_EPSILON
            );
        }
    }

    #[test]
    fn trailing_space_trim_measures_multibyte_utf8_accurately() {
        use super::{FontRefCache, cached_bundled_font, layout_inline_group, measure_line_width};
        use crate::shaping_metrics::VariableAxisConfig;

        let html = r#"<!doctype html><html><body><p id="p"><span>éé </span><b>superlongunbreakableword</b></p></body></html>"#;
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let p_slot = find_slot_by_id(&dom, "p");
        let children = dom.get(p_slot).expect("p slot").children.clone();
        let mut cache = FontRefCache::new();
        let group = layout_inline_group(&dom, &styles, None, &mut cache, &children, Some(100.0));

        assert!(
            group.runs.len() >= 2,
            "expected wrap onto second line, got {:?}",
            group.runs
        );
        let first = &group.runs[0];
        assert_eq!(first.text, "éé");
        let style = styles.get(&first.slot_index).cloned().unwrap_or_default();
        let axes = VariableAxisConfig::from_css(first.font_weight, first.font_stretch)
            .with_italic(first.font_italic)
            .with_optical_size(first.font_size);
        let expected_w =
            measure_line_width(cached_bundled_font(&style), "éé", first.font_size, axes);
        assert!(
            (first.width - expected_w).abs() < 0.01,
            "trimmed width {} must match measured width {expected_w}",
            first.width
        );
    }
}
