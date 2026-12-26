//! Inline formatting context run painter for mixed styled text spans.

use vello_cpu::RenderContext;
use vello_cpu::kurbo::Rect as KRect;

use crate::layout::LayoutBox;

use super::backend::{DEFAULT_TEXT_COLOR, color_with_opacity};
use super::control_paint::resolve_element_font;
use super::scaled::SceneResources;
use super::text_paint::{TextPaintStyle, paint_single_line_text};

/// Paint all positioned [`crate::layout::InlineRun`] entries owned by container `b`.
#[allow(clippy::too_many_arguments)]
pub(super) fn paint_inline_runs(
    ctx: &mut RenderContext,
    b: &LayoutBox,
    box_origin: (f64, f64),
    clip_rect: KRect,
    sx: f32,
    sy: f32,
    scale_min: f32,
    resources: &SceneResources<'_, '_, '_>,
) {
    let runs = b.inline_runs();
    if runs.is_empty() {
        return;
    }
    for run in runs {
        if run.text.is_empty() {
            continue;
        }
        let x0 = box_origin.0 + f64::from(run.x * sx);
        let y0 = box_origin.1 + f64::from(run.y * sy);
        let w = f64::from(run.width * sx).max(1.0);
        let h = f64::from(run.height * sy).max(1.0);
        let run_rect = KRect::new(x0, y0, x0 + w, y0 + h);
        if run_rect.y1 < clip_rect.y0 || run_rect.y0 > clip_rect.y1 {
            continue;
        }
        if let Some(bg) = run.background
            && let Some(paint) = color_with_opacity(bg, run.opacity)
        {
            ctx.set_paint(paint);
            ctx.fill_rect(&run_rect);
        }
        let fg = run.color.unwrap_or(DEFAULT_TEXT_COLOR);
        let Some(paint) = color_with_opacity(fg, run.opacity) else {
            continue;
        };
        let text_style = resources.styles.and_then(|s| s.get(&run.slot_index));
        let paint_style = TextPaintStyle {
            explicit_dir: text_style.and_then(|st| st.direction),
            weight: run.font_weight,
            italic: run.font_italic,
            stretch: run.font_stretch,
            white_space: crate::css::WhiteSpace::NoWrap,
            text_overflow_ellipsis: false,
        };
        let font_px = (run.font_size.max(6.0) * scale_min).min(256.0);
        let paint_max_x = clip_rect.x1.max(run_rect.x1) + 1.0;
        if let Some(ref elem_font) = resolve_element_font(
            run.slot_index,
            Some(&run.text),
            resources.styles,
            resources.resolve_font,
        ) {
            paint_single_line_text(
                ctx,
                elem_font,
                &run.text,
                run_rect,
                paint_max_x,
                font_px,
                paint,
                paint_style,
            );
        } else if let Some(default_font) = resources.font {
            paint_single_line_text(
                ctx,
                default_font,
                &run.text,
                run_rect,
                paint_max_x,
                font_px,
                paint,
                paint_style,
            );
        }
    }
}
