//! Vector Find-in-Page (`Ctrl+F`) bar and highlight overlay renderer.

use crate::model::ShellState;
use crate::shell::font_bitmap::{GLYPH_H, draw_text_rgba_scaled};
use crate::shell::icons::{UiIcon, draw_icon};
use crate::shell::layout::PixelRect;
use crate::shell::paint::ShellPalette;
use crate::shell::vector::{VectorPainter, clamp_scale_factor, scale_u32};

const FIND_BAR_RADIUS: f64 = 10.0;
const FIND_BAR_W: u32 = 336;
const FIND_BAR_H: u32 = 38;
const HIGHLIGHT_ALPHA: u8 = 72;
const ACTIVE_HIGHLIGHT_ALPHA: u8 = 128;

/// Logical-CSS layout rectangles for the floating Find-in-Page bar and its action buttons.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FindBarLayout {
    /// Outer floating card rect.
    pub card: PixelRect,
    /// Query text input region inside `card`.
    pub input: PixelRect,
    /// Previous match (`<`) button rect.
    pub prev_btn: PixelRect,
    /// Next match (`>`) button rect.
    pub next_btn: PixelRect,
    /// Close (`×`) button rect.
    pub close_btn: PixelRect,
}

/// Compute shared logical-CSS rectangles for the floating Find-in-Page bar inside `content`.
#[must_use]
pub fn find_bar_layout(content: PixelRect) -> Option<FindBarLayout> {
    if content.width == 0 || content.height == 0 {
        return None;
    }
    let w = FIND_BAR_W.min(content.width.saturating_sub(16));
    let h = FIND_BAR_H.min(content.height.saturating_sub(8));
    if w == 0 || h == 0 {
        return None;
    }
    let card = PixelRect {
        x: content
            .x
            .saturating_add(content.width)
            .saturating_sub(w)
            .saturating_sub(12.min(content.width.saturating_sub(w))),
        y: content
            .y
            .saturating_add(56.min(content.height.saturating_sub(h))),
        width: w,
        height: h,
    };
    let btn_w = 20u32;
    let btn_h = h.saturating_sub(8).max(1);
    let btn_y = card.y.saturating_add((h.saturating_sub(btn_h)) / 2);
    let (prev_btn, next_btn, close_btn, input_w) = if card.width > 120 {
        let close_x = card.x.saturating_add(card.width).saturating_sub(24);
        let next_x = close_x.saturating_sub(btn_w);
        let prev_x = next_x.saturating_sub(btn_w);
        let input_w = prev_x.saturating_sub(card.x).saturating_sub(4);
        (
            PixelRect {
                x: prev_x,
                y: btn_y,
                width: btn_w,
                height: btn_h,
            },
            PixelRect {
                x: next_x,
                y: btn_y,
                width: btn_w,
                height: btn_h,
            },
            PixelRect {
                x: close_x,
                y: btn_y,
                width: btn_w,
                height: btn_h,
            },
            input_w,
        )
    } else {
        let empty = PixelRect::default();
        (empty, empty, empty, card.width)
    };
    let input = PixelRect {
        x: card.x,
        y: card.y,
        width: input_w,
        height: card.height,
    };
    Some(FindBarLayout {
        card,
        input,
        prev_btn,
        next_btn,
        close_btn,
    })
}

/// Render Find-in-Page highlight rects over `content` and the floating vector Find bar.
#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_find_bar_and_highlights(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    state: &ShellState,
    content: PixelRect,
    palette: &ShellPalette,
    accent: [u8; 4],
    scale: f32,
) {
    if !state.find_bar.open || content.width == 0 || content.height == 0 {
        return;
    }
    let s = clamp_scale_factor(scale);
    let mut painter = VectorPainter::new(cw, ch);
    painter.set_scale(s);
    paint_highlights(&mut painter, state, content, accent);

    let Some(fb) = find_bar_layout(content) else {
        painter.render_into_rgba(buf, cw, ch);
        return;
    };
    let card = fb.card;

    painter.fill_rounded_rect(card, FIND_BAR_RADIUS, palette.overlay_bg);
    painter.stroke_rounded_rect(card, FIND_BAR_RADIUS, 1.0, palette.overlay_border);

    let icon_cy = f64::from(card.y) + f64::from(card.height) * 0.5;
    draw_icon(
        &mut painter,
        UiIcon::Search,
        f64::from(card.x) + 16.0,
        icon_cy,
        13.0,
        1.5,
        palette.text_muted,
    );

    let btns_w = 66u32.min(card.width / 2);
    paint_find_buttons(&mut painter, card, icon_cy, palette);
    painter.render_into_rgba(buf, cw, ch);

    let text_x = card.x.saturating_add(30);
    let text_y = card
        .y
        .saturating_add((card.height.saturating_sub(GLYPH_H)) / 2);
    let counter = if state.find_bar.match_count == 0 {
        "0 / 0".to_owned()
    } else {
        format!(
            "{} / {}",
            state.find_bar.active_match + 1,
            state.find_bar.match_count
        )
    };
    let counter_w = 48u32.min(card.width / 4);
    let query_w = card.width.saturating_sub(30 + btns_w + counter_w + 14);
    let query_text = if state.find_bar.query.is_empty() {
        "Find in page..."
    } else {
        state.find_bar.query.as_str()
    };
    let query_color = if state.find_bar.query.is_empty() {
        palette.text_muted
    } else {
        palette.text
    };
    draw_text_rgba_scaled(
        buf,
        cw,
        ch,
        scale_u32(text_x, s),
        scale_u32(text_y, s),
        scale_u32(query_w, s),
        s,
        query_color,
        query_text,
    );
    draw_text_rgba_scaled(
        buf,
        cw,
        ch,
        scale_u32(text_x.saturating_add(query_w).saturating_add(6), s),
        scale_u32(text_y, s),
        scale_u32(counter_w, s),
        s,
        palette.text_muted,
        &counter,
    );
}

fn paint_highlights(
    painter: &mut VectorPainter,
    state: &ShellState,
    content: PixelRect,
    accent: [u8; 4],
) {
    for (idx, rel) in state.find_bar.highlights.iter().enumerate() {
        let is_active = idx == state.find_bar.active_match;
        let alpha = if is_active {
            ACTIVE_HIGHLIGHT_ALPHA
        } else {
            HIGHLIGHT_ALPHA
        };
        let color = if is_active {
            [245, 178, 36, alpha]
        } else {
            [accent[0], accent[1], accent[2], alpha]
        };
        let clipped = clip_rect(
            PixelRect {
                x: content.x.saturating_add(rel.x),
                y: content.y.saturating_add(rel.y),
                width: rel.width,
                height: rel.height,
            },
            content,
        );
        if clipped.width > 0 && clipped.height > 0 {
            painter.fill_rounded_rect(clipped, 3.0, color);
        }
    }
}

fn paint_find_buttons(
    painter: &mut VectorPainter,
    card: PixelRect,
    icon_cy: f64,
    palette: &ShellPalette,
) {
    if card.width <= 120 {
        return;
    }
    let close_cx = f64::from(card.x.saturating_add(card.width)) - 14.0;
    let next_cx = close_cx - 20.0;
    let prev_cx = next_cx - 20.0;
    draw_icon(
        painter,
        UiIcon::ChevronRight,
        next_cx,
        icon_cy,
        12.0,
        1.5,
        palette.text_muted,
    );
    draw_icon(
        painter,
        UiIcon::Back,
        prev_cx,
        icon_cy,
        11.0,
        1.4,
        palette.text_muted,
    );
    draw_icon(
        painter,
        UiIcon::Close,
        close_cx,
        icon_cy,
        12.0,
        1.5,
        palette.text_muted,
    );
}

fn clip_rect(rect: PixelRect, bounds: PixelRect) -> PixelRect {
    let x0 = rect.x.max(bounds.x);
    let y0 = rect.y.max(bounds.y);
    let x1 = rect
        .x
        .saturating_add(rect.width)
        .min(bounds.x.saturating_add(bounds.width));
    let y1 = rect
        .y
        .saturating_add(rect.height)
        .min(bounds.y.saturating_add(bounds.height));
    PixelRect {
        x: x0,
        y: y0,
        width: x1.saturating_sub(x0),
        height: y1.saturating_sub(y0),
    }
}
