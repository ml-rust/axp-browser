//! Shared vector widgets and scene helpers for `browsr://welcome` and `browsr://settings`.

use axp_browser_proto::{ACCENT_SWATCHES, LayoutPreference, SearchEngine};

use crate::model::{ShellState, ThemeMode};
use crate::shell::font_bitmap::GLYPH_H;
use crate::shell::layout::PixelRect;
use crate::shell::paint::ShellPalette;
use crate::shell::vector::VectorPainter;
use crate::tokens::tokens_for_theme;

use super::actions::InternalHitTarget;

const CARD_RADIUS: f64 = 12.0;
const PILL_RADIUS: f64 = 999.0;
const SWATCH_RADIUS: f64 = 13.0;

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

#[allow(clippy::too_many_arguments)]
pub(super) fn build_search_grid(
    mut painter: Option<&mut VectorPainter>,
    scene: &mut PageScene,
    state: &ShellState,
    x: u32,
    y: u32,
    w: u32,
    palette: &ShellPalette,
    accent: [u8; 4],
) -> u32 {
    let cols = 3u32;
    let gap = 8u32;
    let cell_w = w.saturating_sub(gap * (cols - 1)) / cols;
    let cell_h = 30u32;
    for (idx, &engine) in SearchEngine::ALL.iter().enumerate() {
        let col = (idx as u32) % cols;
        let row = (idx as u32) / cols;
        let rect = PixelRect {
            x: x.saturating_add(col.saturating_mul(cell_w.saturating_add(gap))),
            y: y.saturating_add(row.saturating_mul(cell_h.saturating_add(gap))),
            width: cell_w,
            height: cell_h,
        };
        paint_option_card(
            painter.as_deref_mut(),
            rect,
            state.settings.search_engine == engine,
            palette,
            accent,
        );
        scene.text_centered(rect, 1, palette.text, engine.label());
        scene.hit(rect, InternalHitTarget::SelectSearchEngine(engine));
    }
    let rows = (SearchEngine::ALL.len() as u32).div_ceil(cols);
    y.saturating_add(rows.saturating_mul(cell_h.saturating_add(gap)))
}

#[allow(clippy::too_many_arguments)]
pub(super) fn build_layout_cards(
    mut painter: Option<&mut VectorPainter>,
    scene: &mut PageScene,
    state: &ShellState,
    x: u32,
    y: u32,
    w: u32,
    palette: &ShellPalette,
    accent: [u8; 4],
) -> u32 {
    let gap = 10u32;
    let card_w = w.saturating_sub(gap * 2) / 3;
    let card_h = 74u32;
    for (idx, &layout) in LayoutPreference::ALL.iter().enumerate() {
        let rect = PixelRect {
            x: x.saturating_add((idx as u32).saturating_mul(card_w.saturating_add(gap))),
            y,
            width: card_w,
            height: card_h,
        };
        let active = state.settings.layout == layout;
        paint_option_card(painter.as_deref_mut(), rect, active, palette, accent);
        if let Some(p) = painter.as_deref_mut() {
            draw_layout_wireframe(p, rect, layout, palette, accent, active);
        }
        let label = match layout {
            LayoutPreference::TabsOnTop => "Tabs on top",
            LayoutPreference::TabsOnSide => "Tabs on the side",
            LayoutPreference::UnifiedSidebar => "Unified sidebar",
        };
        let label_rect = PixelRect {
            x: rect.x,
            y: rect.y.saturating_add(card_h.saturating_sub(18)),
            width: rect.width,
            height: 16,
        };
        scene.text_centered(label_rect, 1, palette.text, label);
        scene.hit(rect, InternalHitTarget::SelectLayout(layout));
    }
    y.saturating_add(card_h)
}

fn draw_layout_wireframe(
    painter: &mut VectorPainter,
    card: PixelRect,
    layout: LayoutPreference,
    palette: &ShellPalette,
    accent: [u8; 4],
    active: bool,
) {
    let wx = card.x.saturating_add(24);
    let wy = card.y.saturating_add(10);
    let ww = card.width.saturating_sub(48);
    let wh = 38u32;
    let frame = PixelRect {
        x: wx,
        y: wy,
        width: ww,
        height: wh,
    };
    let bar = if active { accent } else { palette.divider };
    painter.fill_rounded_rect(frame, 4.0, palette.input_bg);
    painter.stroke_rounded_rect(frame, 4.0, 1.0, palette.divider);
    match layout {
        LayoutPreference::TabsOnTop => {
            painter.fill_rounded_rect(
                PixelRect {
                    x: wx + 2,
                    y: wy + 2,
                    width: ww.saturating_sub(4),
                    height: 8,
                },
                2.0,
                bar,
            );
        }
        LayoutPreference::TabsOnSide => {
            painter.fill_rounded_rect(
                PixelRect {
                    x: wx + 2,
                    y: wy + 2,
                    width: 18,
                    height: wh.saturating_sub(4),
                },
                2.0,
                bar,
            );
        }
        LayoutPreference::UnifiedSidebar => {
            painter.fill_rounded_rect(
                PixelRect {
                    x: wx + 2,
                    y: wy + 2,
                    width: 28,
                    height: wh.saturating_sub(4),
                },
                2.0,
                bar,
            );
        }
    }
}

pub(super) fn build_accent_swatches(
    mut painter: Option<&mut VectorPainter>,
    scene: &mut PageScene,
    state: &ShellState,
    x: u32,
    y: u32,
    palette: &ShellPalette,
) -> u32 {
    let step = 38u32;
    let cy = f64::from(y) + SWATCH_RADIUS + 3.0;
    for (idx, &rgb) in ACCENT_SWATCHES.iter().enumerate() {
        let cx =
            f64::from(x.saturating_add((idx as u32).saturating_mul(step))) + SWATCH_RADIUS + 3.0;
        let selected = state.settings.accent_rgb == rgb;
        let rgba = [rgb[0], rgb[1], rgb[2], 255];
        if let Some(p) = painter.as_deref_mut() {
            if selected {
                p.stroke_circle(cx, cy, SWATCH_RADIUS + 3.0, 2.0, rgba);
            } else {
                p.stroke_circle(cx, cy, SWATCH_RADIUS + 1.0, 1.0, palette.divider);
            }
            p.fill_circle(cx, cy, SWATCH_RADIUS - 1.0, rgba);
        }
        let hit = PixelRect {
            x: x.saturating_add((idx as u32).saturating_mul(step)),
            y,
            width: 32,
            height: 32,
        };
        scene.hit(hit, InternalHitTarget::SelectAccent(rgb));
    }
    y.saturating_add(32)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn build_toggle_row(
    mut painter: Option<&mut VectorPainter>,
    scene: &mut PageScene,
    rect: PixelRect,
    label: &str,
    on: bool,
    target: InternalHitTarget,
    palette: &ShellPalette,
    accent: [u8; 4],
) -> u32 {
    paint_option_card(painter.as_deref_mut(), rect, false, palette, accent);
    let track_w = 36u32;
    let track_h = 20u32;
    let track = PixelRect {
        x: rect
            .x
            .saturating_add(rect.width)
            .saturating_sub(track_w + 12),
        y: rect
            .y
            .saturating_add(rect.height.saturating_sub(track_h) / 2),
        width: track_w,
        height: track_h,
    };
    if let Some(p) = painter {
        p.fill_rounded_rect(
            track,
            PILL_RADIUS,
            if on { accent } else { palette.divider },
        );
        let knob_x = if on {
            track.x + track_w - 10
        } else {
            track.x + 10
        };
        let knob_color = if on { palette.on_accent } else { palette.text };
        p.fill_circle(
            f64::from(knob_x),
            f64::from(track.y + track_h / 2),
            7.0,
            knob_color,
        );
    }
    scene.text(
        rect.x.saturating_add(14),
        rect.y
            .saturating_add(rect.height.saturating_sub(GLYPH_H) / 2),
        rect.width.saturating_sub(track_w + 34),
        1,
        palette.text,
        label,
    );
    scene.hit(rect, target);
    rect.y.saturating_add(rect.height)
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
