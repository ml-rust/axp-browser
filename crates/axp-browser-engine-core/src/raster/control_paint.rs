//! Inline `<svg>`, text box, and form control (`<input>` / `<textarea>`) paint helpers.

use skrifa::FontRef;
use vello_cpu::RenderContext;
use vello_cpu::kurbo::{BezPath, Rect as KRect};

use crate::css::{Color, StyleMap, WhiteSpace};
use crate::dom::{NodeKind, NodeSlot, SlabDom};
use crate::layout::{LayoutBox, is_collapsed_select, line_height_px, normalize_whitespace};
use crate::shaping_metrics::VariableAxisConfig;

use super::backend::{
    DEFAULT_TEXT_COLOR, MAX_CAPTURE_DIM, color_with_opacity, draw_raw_rgba_frame,
};
use super::scaled::{FontResolver, SceneResources};
use super::text_paint::{TextPaintStyle, paint_text_with_font};

const PLACEHOLDER_TEXT_COLOR: Color = Color {
    r: 0x75,
    g: 0x75,
    b: 0x75,
    a: 0xFF,
};

pub(super) fn paint_svg_box(
    ctx: &mut RenderContext,
    dom: &SlabDom,
    slot_index: u32,
    rect: KRect,
    opacity: f32,
) {
    let target_w = (rect.width().round() as u32).clamp(0, MAX_CAPTURE_DIM);
    let target_h = (rect.height().round() as u32).clamp(0, MAX_CAPTURE_DIM);
    if target_w == 0 || target_h == 0 {
        return;
    }
    let list = crate::svg::build_svg_display_list(
        dom,
        slot_index,
        rect.width() as f32,
        rect.height() as f32,
    );
    if list.commands.is_empty() {
        return;
    }
    let rgba = crate::svg::rasterize_svg_display_list_cpu(&list, target_w, target_h);
    let _ = draw_raw_rgba_frame(ctx, target_w, target_h, &rgba, rect, opacity);
}

pub(super) fn paint_text_box(
    ctx: &mut RenderContext,
    text: &str,
    b: &LayoutBox,
    rect: KRect,
    scale_min: f32,
    resources: &SceneResources<'_, '_, '_>,
) {
    let text_style = resources.styles.and_then(|s| s.get(&b.slot_index));
    let paint_style = TextPaintStyle {
        explicit_dir: text_style.and_then(|st| st.direction),
        weight: text_style.map_or(400, |st| st.font_weight),
        italic: text_style.is_some_and(|st| st.font_italic),
        stretch: text_style.map_or(100.0, |st| st.font_stretch),
        white_space: text_style.map_or(WhiteSpace::Normal, |st| st.white_space),
        text_overflow_ellipsis: text_style.is_some_and(|st| st.text_overflow_ellipsis),
    };
    if let Some(ref elem_font) = resolve_element_font(
        b.slot_index,
        Some(text),
        resources.styles,
        resources.resolve_font,
    ) {
        paint_text_with_font(ctx, elem_font, text, b, rect, scale_min, paint_style);
    } else if let Some(default_font) = resources.font {
        paint_text_with_font(ctx, default_font, text, b, rect, scale_min, paint_style);
    }
}

pub(super) fn paint_form_control_text(
    ctx: &mut RenderContext,
    slot: &NodeSlot,
    b: &LayoutBox,
    rect: KRect,
    scale_min: f32,
    resources: &SceneResources<'_, '_, '_>,
) {
    if is_collapsed_select(slot) {
        paint_collapsed_select(ctx, slot, b, rect, scale_min, resources);
        return;
    }
    let Some((text, is_placeholder)) = control_display_text(slot) else {
        return;
    };
    let bw = if b.border_width.is_finite() {
        b.border_width.max(0.0)
    } else {
        0.0
    };
    let pad_x = f64::from((bw + 4.0) * scale_min).min(rect.width() * 0.25);
    let pad_y = f64::from((bw + 2.0) * scale_min).min(rect.height() * 0.25);
    let mut text_rect = KRect::new(
        rect.x0 + pad_x,
        rect.y0 + pad_y,
        rect.x1 - pad_x,
        rect.y1 - pad_y,
    );
    if text_rect.width() <= 0.0 || text_rect.height() <= 0.0 {
        return;
    }
    if slot.tag().is_some_and(|t| t.eq_ignore_ascii_case("input")) {
        let font_px = (b.font_size.max(6.0) * scale_min).min(256.0);
        let text_style = resources.styles.and_then(|s| s.get(&b.slot_index));
        let axes = VariableAxisConfig::from_css(
            text_style.map_or(400, |st| st.font_weight),
            text_style.map_or(100.0, |st| st.font_stretch),
        )
        .with_italic(text_style.is_some_and(|st| st.font_italic))
        .with_optical_size(font_px);
        let lh = f64::from(line_height_px(resources.font, font_px, axes));
        if text_rect.height() > lh {
            let offset = 0.5 * (text_rect.height() - lh);
            text_rect.y0 += offset;
        }
    }
    if is_placeholder {
        let mut ph_box = b.clone();
        ph_box.color = Some(PLACEHOLDER_TEXT_COLOR);
        paint_text_box(ctx, text, &ph_box, text_rect, scale_min, resources);
    } else {
        paint_text_box(ctx, text, b, text_rect, scale_min, resources);
    }
}

fn control_display_text(slot: &NodeSlot) -> Option<(&str, bool)> {
    let tag = slot.tag()?;
    let is_input = tag.eq_ignore_ascii_case("input");
    let is_textarea = tag.eq_ignore_ascii_case("textarea");
    if !is_input && !is_textarea {
        return None;
    }
    if is_input
        && let Some(ty) = slot.attr("type")
        && (ty.eq_ignore_ascii_case("hidden")
            || ty.eq_ignore_ascii_case("password")
            || ty.eq_ignore_ascii_case("checkbox")
            || ty.eq_ignore_ascii_case("radio")
            || ty.eq_ignore_ascii_case("range")
            || ty.eq_ignore_ascii_case("color")
            || ty.eq_ignore_ascii_case("image"))
    {
        return None;
    }
    if let Some(val) = slot.value.as_deref()
        && !val.is_empty()
    {
        return Some((val, false));
    }
    if let Some(val) = slot.attr("value")
        && !val.is_empty()
    {
        return Some((val, false));
    }
    if let Some(ph) = slot.attr("placeholder")
        && !ph.is_empty()
    {
        return Some((ph, true));
    }
    None
}

fn paint_collapsed_select(
    ctx: &mut RenderContext,
    slot: &NodeSlot,
    b: &LayoutBox,
    rect: KRect,
    scale_min: f32,
    resources: &SceneResources<'_, '_, '_>,
) {
    let bw = if b.border_width.is_finite() {
        b.border_width.max(0.0)
    } else {
        0.0
    };
    let pad_x = f64::from((bw + 5.0) * scale_min).min(rect.width() * 0.25);
    let pad_y = f64::from((bw + 2.0) * scale_min).min(rect.height() * 0.25);
    let indicator_w = f64::from(14.0 * scale_min).min(rect.width() * 0.25);
    let mut text_rect = KRect::new(
        rect.x0 + pad_x,
        rect.y0 + pad_y,
        (rect.x1 - pad_x - indicator_w).max(rect.x0 + pad_x),
        rect.y1 - pad_y,
    );
    if let Some(dom) = resources.dom
        && let Some(label) = selected_option_label(dom, slot)
        && !label.is_empty()
        && text_rect.width() > 1.0
        && text_rect.height() > 1.0
    {
        let font_px = (b.font_size.max(6.0) * scale_min).min(256.0);
        let text_style = resources.styles.and_then(|s| s.get(&b.slot_index));
        let axes = VariableAxisConfig::from_css(
            text_style.map_or(400, |st| st.font_weight),
            text_style.map_or(100.0, |st| st.font_stretch),
        )
        .with_italic(text_style.is_some_and(|st| st.font_italic))
        .with_optical_size(font_px);
        let lh = f64::from(line_height_px(resources.font, font_px, axes));
        if text_rect.height() > lh {
            text_rect.y0 += 0.5 * (text_rect.height() - lh);
        }
        let paint_style = TextPaintStyle {
            explicit_dir: text_style.and_then(|st| st.direction),
            weight: text_style.map_or(400, |st| st.font_weight),
            italic: text_style.is_some_and(|st| st.font_italic),
            stretch: text_style.map_or(100.0, |st| st.font_stretch),
            white_space: WhiteSpace::NoWrap,
            text_overflow_ellipsis: true,
        };
        ctx.push_clip_rect(&text_rect);
        if let Some(ref elem_font) = resolve_element_font(
            b.slot_index,
            Some(&label),
            resources.styles,
            resources.resolve_font,
        ) {
            paint_text_with_font(ctx, elem_font, &label, b, text_rect, scale_min, paint_style);
        } else if let Some(default_font) = resources.font {
            paint_text_with_font(
                ctx,
                default_font,
                &label,
                b,
                text_rect,
                scale_min,
                paint_style,
            );
        }
        ctx.pop_clip();
    }

    paint_select_chevron(ctx, b, rect, pad_x, indicator_w, scale_min);
}

fn paint_select_chevron(
    ctx: &mut RenderContext,
    b: &LayoutBox,
    rect: KRect,
    pad_x: f64,
    indicator_w: f64,
    scale_min: f32,
) {
    if indicator_w < 4.0 || rect.height() < 6.0 {
        return;
    }
    let cx = rect.x1 - pad_x - indicator_w * 0.45;
    let cy = 0.5 * (rect.y0 + rect.y1);
    let half_w = f64::from(3.5 * scale_min).min(indicator_w * 0.35);
    let half_h = f64::from(2.2 * scale_min).min(rect.height() * 0.18);
    let mut tri = BezPath::new();
    tri.move_to((cx - half_w, cy - half_h));
    tri.line_to((cx + half_w, cy - half_h));
    tri.line_to((cx, cy + half_h));
    tri.close_path();
    let fg = b.color.unwrap_or(DEFAULT_TEXT_COLOR);
    if let Some(paint) = color_with_opacity(fg, b.opacity * 0.65) {
        ctx.set_paint(paint);
        ctx.fill_path(&tri);
    }
}

fn selected_option_label(dom: &SlabDom, select_slot: &NodeSlot) -> Option<String> {
    let mut options = Vec::new();
    collect_select_options(dom, &select_slot.children, 0, &mut options);
    if options.is_empty() {
        return None;
    }
    let chosen = if let Some(val) = select_slot.value.as_deref()
        && !val.is_empty()
    {
        options
            .iter()
            .copied()
            .find(|&opt_idx| {
                dom.get(opt_idx).is_some_and(|opt| {
                    opt.attr("value")
                        .map_or_else(|| option_label(dom, opt) == val, |v| v == val)
                })
            })
            .or_else(|| options.first().copied())
    } else {
        options
            .iter()
            .copied()
            .find(|&opt_idx| {
                dom.get(opt_idx)
                    .is_some_and(|opt| opt.attr("selected").is_some())
            })
            .or_else(|| options.first().copied())
    };
    let opt = dom.get(chosen?)?;
    Some(option_label(dom, opt))
}

fn collect_select_options(dom: &SlabDom, children: &[u32], depth: usize, out: &mut Vec<u32>) {
    if depth > 8 {
        return;
    }
    for &child_idx in children {
        let Some(slot) = dom.get(child_idx) else {
            continue;
        };
        if slot.tag().is_some_and(|t| t.eq_ignore_ascii_case("option")) {
            out.push(child_idx);
        } else if slot
            .tag()
            .is_some_and(|t| t.eq_ignore_ascii_case("optgroup"))
        {
            collect_select_options(dom, &slot.children, depth + 1, out);
        }
    }
}

fn option_label(dom: &SlabDom, opt: &NodeSlot) -> String {
    if let Some(label) = opt.attr("label")
        && !label.trim().is_empty()
    {
        return normalize_whitespace(label, WhiteSpace::Normal, true);
    }
    let mut raw = String::new();
    collect_option_text(dom, &opt.children, 0, &mut raw);
    normalize_whitespace(&raw, WhiteSpace::Normal, true)
}

fn collect_option_text(dom: &SlabDom, children: &[u32], depth: usize, out: &mut String) {
    if depth > 8 {
        return;
    }
    for &child_idx in children {
        let Some(slot) = dom.get(child_idx) else {
            continue;
        };
        match &slot.kind {
            NodeKind::Text(t) => out.push_str(t),
            NodeKind::Element { .. } => collect_option_text(dom, &slot.children, depth + 1, out),
            _ => {}
        }
    }
}

pub(super) fn resolve_element_font<'f>(
    slot_index: u32,
    text: Option<&str>,
    styles: Option<&StyleMap>,
    resolve_font: Option<FontResolver<'_, 'f>>,
) -> Option<FontRef<'f>> {
    let resolver = resolve_font?;
    let style = styles?.get(&slot_index)?;
    let bytes = resolver(
        style.font_family.as_deref(),
        style.font_weight,
        style.font_italic,
        text,
    )?;
    FontRef::new(bytes).ok()
}

#[cfg(test)]
mod tests {
    use crate::css::compute_styles;
    use crate::dom::parse_html_chunked;
    use crate::fonts::resolve_bundled_orlo_font;
    use crate::layout::{Viewport, compute_layout};
    use crate::raster::{PaintContext, render_rgba_with_resources};

    #[test]
    fn inline_svg_receives_intrinsic_size_and_paints_fill_pixels() {
        let html = r##"<!doctype html><html><body style="margin:0;padding:0;background:#ffffff;">
            <svg id="logo" width="80" height="40" viewBox="0 0 80 40">
                <rect x="0" y="0" width="80" height="40" fill="#2266cc" />
            </svg>
        </body></html>"##;
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let vp = Viewport {
            width: 120.0,
            height: 80.0,
            scroll_x: 0.0,
            scroll_y: 0.0,
        };
        let layout = compute_layout(&dom, &styles, vp);
        let svg_slot = (0..dom.len() as u32)
            .find(|&i| dom.get(i).and_then(|s| s.attr("id")) == Some("logo"))
            .expect("svg slot");
        let svg_box = layout
            .boxes()
            .iter()
            .find(|b| b.slot_index == svg_slot)
            .expect("svg layout box");
        assert_eq!(svg_box.bounds.width, 80.0);
        assert_eq!(svg_box.bounds.height, 40.0);

        let frame =
            render_rgba_with_resources(&dom, &layout, &styles, &PaintContext::default(), 120, 80)
                .expect("render inline svg");
        let idx = ((20 * frame.width + 40) * 4) as usize;
        assert_eq!(
            [
                frame.rgba[idx],
                frame.rgba[idx + 1],
                frame.rgba[idx + 2],
                frame.rgba[idx + 3],
            ],
            [0x22, 0x66, 0xCC, 0xFF],
            "inline <svg> interior pixel must match SVG fill"
        );
    }

    #[test]
    fn input_submit_paints_value_text_inside_control_box() {
        let html = r##"<!doctype html><html><body style="margin:0;padding:0;background:#ffffff;">
            <input id="btn" type="submit" value="Google Search"
                style="position:absolute;left:10px;top:10px;width:160px;height:36px;background:#f8f9fa;color:#202124;font-size:14px;">
        </body></html>"##;
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let vp = Viewport {
            width: 200.0,
            height: 60.0,
            scroll_x: 0.0,
            scroll_y: 0.0,
        };
        let layout = compute_layout(&dom, &styles, vp);
        let font_bytes = resolve_bundled_orlo_font(None, 400, false);
        let ctx = PaintContext {
            font_bytes: Some(font_bytes),
            ..PaintContext::default()
        };
        let frame =
            render_rgba_with_resources(&dom, &layout, &styles, &ctx, 200, 60).expect("render");
        let mut ink_pixels = 0usize;
        for y in 12..44u32 {
            for x in 12..168u32 {
                let idx = ((y * frame.width + x) * 4) as usize;
                let (r, g, b) = (frame.rgba[idx], frame.rgba[idx + 1], frame.rgba[idx + 2]);
                if r < 0xA0 && g < 0xA0 && b < 0xA0 {
                    ink_pixels += 1;
                }
            }
        }
        assert!(
            ink_pixels > 40,
            "expected dark text ink pixels for <input value=\"Google Search\">, got {ink_pixels}"
        );
    }

    #[test]
    fn collapsed_select_paints_selected_option_and_chevron_only() {
        let html = r##"<!doctype html><html><body style="margin:0;padding:0;background:#ffffff;">
            <select id="region" style="position:absolute;left:10px;top:10px;width:160px;height:28px;background:#f8f9fa;color:#202124;font-size:14px;border:1px solid #cccccc;">
                <option value="all">All Regions</option>
                <option value="ar" selected>Argentina</option>
                <option value="us">United States</option>
            </select>
        </body></html>"##;
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let vp = Viewport {
            width: 200.0,
            height: 80.0,
            scroll_x: 0.0,
            scroll_y: 0.0,
        };
        let layout = compute_layout(&dom, &styles, vp);
        for slot in dom.iter_slots() {
            if slot.tag() == Some("option") {
                assert!(
                    layout.get(slot.slot_index).is_none(),
                    "collapsed <select> must not lay out <option> descendants"
                );
            }
        }
        let font_bytes = resolve_bundled_orlo_font(None, 400, false);
        let ctx = PaintContext {
            font_bytes: Some(font_bytes),
            ..PaintContext::default()
        };
        let frame =
            render_rgba_with_resources(&dom, &layout, &styles, &ctx, 200, 80).expect("render");
        let mut label_ink = 0usize;
        for y in 12..36u32 {
            for x in 14..145u32 {
                let idx = ((y * frame.width + x) * 4) as usize;
                if frame.rgba[idx] < 0xA0
                    && frame.rgba[idx + 1] < 0xA0
                    && frame.rgba[idx + 2] < 0xA0
                {
                    label_ink += 1;
                }
            }
        }
        let mut chevron_ink = 0usize;
        for y in 16..32u32 {
            for x in 150..168u32 {
                let idx = ((y * frame.width + x) * 4) as usize;
                if frame.rgba[idx] < 0xC0
                    && frame.rgba[idx + 1] < 0xC0
                    && frame.rgba[idx + 2] < 0xC0
                {
                    chevron_ink += 1;
                }
            }
        }
        assert!(
            label_ink > 25,
            "expected selected option label ink, got {label_ink}"
        );
        assert!(
            chevron_ink > 5,
            "expected dropdown chevron ink, got {chevron_ink}"
        );
    }
}
