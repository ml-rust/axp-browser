//! Shared layout constants, styled-text helpers, and manager UI primitives.

use crate::shell::font_vector::{UiFont, measure_text_styled, vertical_center_text_y};
use crate::shell::icons::{UiIcon, draw_browsr_logo, draw_icon};
use crate::shell::layout::PixelRect;
use crate::shell::paint::ShellPalette;
use crate::shell::vector::VectorPainter;

use super::actions::InternalHitTarget;
use super::widgets::PageScene;

pub(super) const NAV_WIDE_W: u32 = 230;
pub(super) const NAV_MEDIUM_W: u32 = 188;
pub(super) const NAV_COMPACT_H: u32 = 44;
pub(super) const BP_MEDIUM: u32 = 1050;
pub(super) const BP_COMPACT: u32 = 840;
pub(super) const LIBRARY_MAX_W: u32 = 850;
pub(super) const NAV_PAD_X: u32 = 10;
pub(super) const HEADER_TOP_Y: u32 = 44;
pub(super) const FILTER_H: u32 = 42;
pub(super) const FILTER_MARGIN_Y: u32 = 22;
pub(super) const FILTER_TO_CARD_GAP: u32 = 24;
pub(super) const ROW_H: u32 = 60;
pub(super) const ROW_PAD_X: u32 = 22;
pub(super) const CARD_RADIUS: f64 = 15.0;
pub(super) const FILTER_RADIUS: f64 = 10.0;
pub(super) const SMALL_RADIUS: f64 = 10.0;
pub(super) const PILL_RADIUS: f64 = 999.0;
pub(super) const SWITCH_W: u32 = 36;
pub(super) const SWITCH_H: u32 = 21;
pub(super) const NAV_ICON_SIZE: f64 = 18.0;
pub(super) const NAV_ICON_STROKE: f64 = 1.8;
pub(super) const BRAND_LOGO_SIZE: f64 = 34.0;

/// Positioned vector text draw op using embedded variable Orlo fonts.
pub(super) struct StyledLabel {
    pub(super) x: u32,
    pub(super) y: u32,
    pub(super) max_w: u32,
    pub(super) font_px: f32,
    pub(super) font: UiFont,
    pub(super) color: [u8; 4],
    pub(super) text: String,
}

#[allow(clippy::too_many_arguments)]
pub(super) fn push_styled(
    styled: &mut Vec<StyledLabel>,
    x: u32,
    y: u32,
    max_w: u32,
    font_px: f32,
    font: UiFont,
    color: [u8; 4],
    text: impl Into<String>,
) {
    if max_w > 0 {
        styled.push(StyledLabel {
            x,
            y,
            max_w,
            font_px,
            font,
            color,
            text: text.into(),
        });
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn emit_text(
    scene: &mut PageScene,
    styled: &mut Vec<StyledLabel>,
    x: u32,
    y: u32,
    max_w: u32,
    font_px: f32,
    font: UiFont,
    color: [u8; 4],
    text: impl Into<String>,
) {
    let s = text.into();
    let scale = if font_px >= 22.0 { 2 } else { 1 };
    push_styled(styled, x, y, max_w, font_px, font, color, s.clone());
    scene.text(x, y, max_w, scale, color, s);
}

pub(super) fn emit_text_centered(
    scene: &mut PageScene,
    styled: &mut Vec<StyledLabel>,
    rect: PixelRect,
    font_px: f32,
    font: UiFont,
    color: [u8; 4],
    text: impl Into<String>,
) {
    let s = text.into();
    let tw = measure_text_styled(font_px, font, &s);
    let x = rect.x.saturating_add(rect.width.saturating_sub(tw) / 2);
    let y = vertical_center_text_y(rect.y, rect.height, font_px, font);
    let max_w = rect.x.saturating_add(rect.width).saturating_sub(x);
    push_styled(styled, x, y, max_w, font_px, font, color, s.clone());
    scene.text_centered(rect, 1, color, s);
}

#[allow(clippy::too_many_arguments)]
pub(super) fn draw_rail_brand_header(
    painter: Option<&mut VectorPainter>,
    scene: &mut PageScene,
    styled: &mut Vec<StyledLabel>,
    nav: PixelRect,
    _eyebrow: &str,
    _palette: &ShellPalette,
    accent: [u8; 4],
) -> u32 {
    let top = nav.y.saturating_add(18);
    let pad_x = nav.x.saturating_add(NAV_PAD_X + 8);
    if let Some(p) = painter {
        let logo_cx = f64::from(pad_x) + BRAND_LOGO_SIZE * 0.5;
        let logo_cy = f64::from(top) + BRAND_LOGO_SIZE * 0.5;
        draw_browsr_logo(p, logo_cx, logo_cy, BRAND_LOGO_SIZE);
    }
    let word_x = pad_x.saturating_add(BRAND_LOGO_SIZE as u32 + 5);
    let word_w = nav
        .x
        .saturating_add(nav.width)
        .saturating_sub(word_x.saturating_add(8));
    let word_y = vertical_center_text_y(top, BRAND_LOGO_SIZE as u32, 26.0, UiFont::Bold);
    emit_text(
        scene,
        styled,
        word_x,
        word_y,
        word_w,
        26.0,
        UiFont::Bold,
        accent,
        "browsr",
    );
    top.saturating_add(BRAND_LOGO_SIZE as u32 + 20)
}

/// Paint the rounded search/filter input bar shared by settings and library screens.
///
/// Returns the `y` coordinate where the first content card should begin below the bar.
#[allow(clippy::too_many_arguments)]
pub(super) fn paint_filter_bar(
    painter: Option<&mut VectorPainter>,
    scene: &mut PageScene,
    styled: &mut Vec<StyledLabel>,
    x: u32,
    y: u32,
    width: u32,
    filter: &str,
    placeholder: &str,
    focused: bool,
    palette: &ShellPalette,
    accent: [u8; 4],
) -> u32 {
    let filter_box = PixelRect {
        x,
        y,
        width,
        height: FILTER_H,
    };
    scene.hit(filter_box, InternalHitTarget::FocusFilterInput);
    if let Some(p) = painter {
        p.fill_rounded_rect(filter_box, FILTER_RADIUS, palette.bg);
        let (border_w, border_color) = if focused {
            (2.0, accent)
        } else {
            (1.0, palette.divider)
        };
        p.stroke_rounded_rect(filter_box, FILTER_RADIUS, border_w, border_color);
        draw_icon(
            p,
            UiIcon::Search,
            f64::from(x.saturating_add(19)),
            f64::from(y) + f64::from(FILTER_H) * 0.5,
            16.0,
            1.8,
            if focused { accent } else { palette.text_muted },
        );
    }
    let trimmed = filter.trim();
    let (display, color) = if trimmed.is_empty() {
        (placeholder, palette.text_muted)
    } else {
        (trimmed, palette.text)
    };
    let text_x = x.saturating_add(38);
    let text_y = vertical_center_text_y(y, FILTER_H, 14.0, UiFont::Regular);
    emit_text(
        scene,
        styled,
        text_x,
        text_y,
        width.saturating_sub(50),
        14.0,
        UiFont::Regular,
        color,
        display,
    );
    y.saturating_add(FILTER_H.saturating_add(FILTER_TO_CARD_GAP))
}
