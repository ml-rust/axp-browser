//! Shared vector widgets and scene helpers for `browsr://welcome` and `browsr://settings`.

use crate::model::ThemeMode;
use crate::shell::font_bitmap::GLYPH_H;
use crate::shell::layout::PixelRect;
use crate::shell::paint::ShellPalette;
use crate::shell::vector::VectorPainter;
use crate::tokens::tokens_for_theme;

use super::actions::InternalHitTarget;

const CARD_RADIUS: f64 = 12.0;

pub(super) struct HitBox {
    pub(super) rect: PixelRect,
    pub(super) target: InternalHitTarget,
}

pub(super) struct LabelOp {
    pub(super) x: u32,
    pub(super) y: u32,
    pub(super) max_w: u32,
    pub(super) scale: u32,
    pub(super) color: [u8; 4],
    pub(super) text: String,
}

pub(super) struct PageScene {
    pub(super) hits: Vec<HitBox>,
    pub(super) labels: Vec<LabelOp>,
}

impl PageScene {
    pub(super) fn new() -> Self {
        Self {
            hits: Vec::new(),
            labels: Vec::new(),
        }
    }

    pub(super) fn hit(&mut self, rect: PixelRect, target: InternalHitTarget) {
        if rect.width > 0 && rect.height > 0 {
            self.hits.push(HitBox { rect, target });
        }
    }

    pub(super) fn text(
        &mut self,
        x: u32,
        y: u32,
        max_w: u32,
        scale: u32,
        color: [u8; 4],
        text: impl Into<String>,
    ) {
        if max_w > 0 {
            self.labels.push(LabelOp {
                x,
                y,
                max_w,
                scale,
                color,
                text: text.into(),
            });
        }
    }

    pub(super) fn text_centered(
        &mut self,
        rect: PixelRect,
        scale: u32,
        color: [u8; 4],
        text: impl Into<String>,
    ) {
        let s = text.into();
        let sc = scale.max(1);
        let tw = crate::shell::font_vector::measure_text_width(&s, sc as f32).ceil() as u32;
        let x = rect.x.saturating_add(rect.width.saturating_sub(tw) / 2);
        let text_h = GLYPH_H.saturating_mul(sc);
        let y = rect
            .y
            .saturating_add(rect.height.saturating_sub(text_h) / 2);
        let max_w = rect.x.saturating_add(rect.width).saturating_sub(x);
        self.text(x, y, max_w, sc, color, s);
    }
}

pub(super) fn paint_option_card(
    painter: Option<&mut VectorPainter>,
    rect: PixelRect,
    selected: bool,
    palette: &ShellPalette,
    accent: [u8; 4],
) {
    let Some(p) = painter else {
        return;
    };
    let bg = if selected {
        palette.tint
    } else {
        palette.panel
    };
    let border = if selected { accent } else { palette.divider };
    let sw = if selected { 1.5 } else { 1.0 };
    p.fill_rounded_rect(rect, CARD_RADIUS.min(f64::from(rect.height) * 0.35), bg);
    p.stroke_rounded_rect(
        rect,
        CARD_RADIUS.min(f64::from(rect.height) * 0.35),
        sw,
        border,
    );
}

pub(super) fn dummy_palette() -> ShellPalette {
    let t = tokens_for_theme(ThemeMode::Light);
    let z = [0, 0, 0, 255];
    ShellPalette {
        bg: z,
        panel: t.panel,
        sidebar_bg: z,
        sidebar_top: z,
        omnibox_bg: z,
        input_bg: z,
        input_border: z,
        raised: t.raised,
        tint: t.tint,
        on_accent: t.on_accent,
        info: t.info,
        tab_active_bg: z,
        hover_bg: z,
        press_bg: z,
        divider: z,
        border_hairline: z,
        text: z,
        text_muted: z,
        tls_ok: z,
        tls_warn: z,
        banner_bg: z,
        banner_text: z,
        content_bg: z,
        overlay_bg: z,
        overlay_border: z,
    }
}
