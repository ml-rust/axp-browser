//! Inline `<svg>`, text box, and form control (`<input>` / `<textarea>`) paint helpers.

use skrifa::FontRef;
use vello_cpu::RenderContext;
use vello_cpu::kurbo::Rect as KRect;

use crate::css::{Color, StyleMap, WhiteSpace};
use crate::dom::{NodeSlot, SlabDom};
use crate::layout::{LayoutBox, line_height_px};
use crate::shaping_metrics::VariableAxisConfig;

use super::backend::{MAX_CAPTURE_DIM, draw_raw_rgba_frame};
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

fn resolve_element_font<'f>(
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
}
