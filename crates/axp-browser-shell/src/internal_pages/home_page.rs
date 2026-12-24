//! New Tab / Home page (`browsr://home`) with atmospheric backdrop and quick-access cards.

use crate::dialogs::is_dark_palette;
use crate::model::ShellState;
use crate::shell::font_vector::{UiFont, measure_text_styled, vertical_center_text_y};
use crate::shell::icons::{UiIcon, draw_icon};
use crate::shell::layout::PixelRect;
use crate::shell::paint::ShellPalette;
use crate::shell::vector::VectorPainter;

use super::actions::InternalHitTarget;
use super::manager_ui::{StyledLabel, push_styled};
use super::widgets::PageScene;

const HERO_H: u32 = 46;
const SUBTITLE_H: u32 = 22;
const SUBTITLE_GAP_Y: u32 = 10;
const SEARCH_MAX_W: u32 = 420;
const SEARCH_MARGIN_X: u32 = 48;
const SEARCH_H: u32 = 46;
const SEARCH_GAP_Y: u32 = 28;
const SEARCH_ICON_SIZE: f64 = 16.0;
const SEARCH_ICON_PAD_X: u32 = 18;
const PILL_RADIUS: f64 = 999.0;
const CARDS_GAP_Y: u32 = 32;
const CARD_DEFAULT_W: u32 = 180;
const CARD_H: u32 = 68;
const CARD_GAP_X: u32 = 14;
const CARD_RADIUS: f64 = 12.0;
const CARD_ICON_SIZE: f64 = 18.0;
const CARD_PAD_X: u32 = 16;
const ICON_STROKE: f64 = 1.8;
const MAX_QUICK_LINKS: usize = 4;

const DARK_GRAD: ([u8; 4], [u8; 4]) = ([0x10, 0x1d, 0x2d, 0xff], [0x0d, 0x38, 0x3c, 0xff]);
const LIGHT_GRAD: ([u8; 4], [u8; 4]) = ([0xe9, 0xf3, 0xf5, 0xff], [0xd5, 0xed, 0xe8, 0xff]);

fn url_host(url: &str) -> &str {
    let trimmed = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .unwrap_or(url);
    trimmed.split('/').next().unwrap_or(trimmed)
}

/// Build the `browsr://home` vector scene and styled text operations inside `content_rect`.
pub(super) fn build_home_page_styled(
    state: &ShellState,
    content_rect: PixelRect,
    palette: &ShellPalette,
    mut painter: Option<&mut VectorPainter>,
    accent: [u8; 4],
) -> (PageScene, Vec<StyledLabel>) {
    let mut scene = PageScene::new();
    let mut styled: Vec<StyledLabel> = Vec::new();
    if content_rect.width == 0 || content_rect.height == 0 {
        return (scene, styled);
    }

    let (grad_start, grad_end) = if is_dark_palette(palette) {
        DARK_GRAD
    } else {
        LIGHT_GRAD
    };
    if let Some(p) = painter.as_deref_mut() {
        p.fill_linear_gradient_rect(content_rect, 0.0, grad_start, grad_end);
    }

    let hero_h = HERO_H + SUBTITLE_GAP_Y + SUBTITLE_H + SEARCH_GAP_Y + SEARCH_H;
    let anchor_y = content_rect
        .y
        .saturating_add((content_rect.height as f32 * 0.34).round() as u32);
    let title_y = anchor_y
        .saturating_sub(hero_h / 2)
        .max(content_rect.y.saturating_add(16));
    let subtitle_y = title_y.saturating_add(HERO_H + SUBTITLE_GAP_Y);
    let search_y = subtitle_y.saturating_add(SUBTITLE_H + SEARCH_GAP_Y);
    let cards_y = search_y.saturating_add(SEARCH_H + CARDS_GAP_Y);

    let space_name = state
        .active_workspace()
        .map_or("New Tab", |ws| ws.name.as_str());
    push_centered_label(
        &mut styled,
        content_rect,
        title_y,
        42.0,
        UiFont::Bold,
        palette.text,
        space_name,
    );
    push_centered_label(
        &mut styled,
        content_rect,
        subtitle_y,
        15.0,
        UiFont::Regular,
        palette.text_muted,
        "Search the web or jump to a saved bookmark",
    );
    paint_search_pill(
        painter.as_deref_mut(),
        &mut scene,
        &mut styled,
        content_rect,
        search_y,
        palette,
    );
    paint_quick_access_row(
        painter,
        &mut scene,
        &mut styled,
        state,
        content_rect,
        cards_y,
        palette,
        accent,
    );
    (scene, styled)
}

fn push_centered_label(
    styled: &mut Vec<StyledLabel>,
    container: PixelRect,
    y: u32,
    font_px: f32,
    font: UiFont,
    color: [u8; 4],
    text: &str,
) {
    let text_w = measure_text_styled(font_px, font, text);
    let x = container
        .x
        .saturating_add(container.width.saturating_sub(text_w) / 2);
    let max_w = container
        .x
        .saturating_add(container.width)
        .saturating_sub(x);
    push_styled(styled, x, y, max_w, font_px, font, color, text);
}

fn paint_search_pill(
    painter: Option<&mut VectorPainter>,
    scene: &mut PageScene,
    styled: &mut Vec<StyledLabel>,
    content_rect: PixelRect,
    y: u32,
    palette: &ShellPalette,
) {
    let pill_w = SEARCH_MAX_W.min(content_rect.width.saturating_sub(SEARCH_MARGIN_X));
    if pill_w == 0 {
        return;
    }
    let pill_x = content_rect
        .x
        .saturating_add(content_rect.width.saturating_sub(pill_w) / 2);
    let pill_rect = PixelRect {
        x: pill_x,
        y,
        width: pill_w,
        height: SEARCH_H,
    };
    scene.hit(pill_rect, InternalHitTarget::FocusOmnibox);

    if let Some(p) = painter {
        p.draw_shadow_stack(pill_rect, PILL_RADIUS, 0.8);
        p.fill_rounded_rect(pill_rect, PILL_RADIUS, palette.panel);
        p.stroke_rounded_rect(pill_rect, PILL_RADIUS, 1.0, palette.divider);
        let icon_cx = f64::from(pill_x + SEARCH_ICON_PAD_X) + SEARCH_ICON_SIZE * 0.5;
        let icon_cy = f64::from(y) + f64::from(SEARCH_H) * 0.5;
        draw_icon(
            p,
            UiIcon::Search,
            icon_cx,
            icon_cy,
            SEARCH_ICON_SIZE,
            ICON_STROKE,
            palette.text_muted,
        );
    }

    let text_x = pill_x.saturating_add(SEARCH_ICON_PAD_X + SEARCH_ICON_SIZE as u32 + 10);
    let text_max_w = pill_x
        .saturating_add(pill_w)
        .saturating_sub(SEARCH_ICON_PAD_X)
        .saturating_sub(text_x);
    let text_y = vertical_center_text_y(y, SEARCH_H, 14.0, UiFont::Regular);
    push_styled(
        styled,
        text_x,
        text_y,
        text_max_w,
        14.0,
        UiFont::Regular,
        palette.text_muted,
        "Search or enter address",
    );
}

#[allow(clippy::too_many_arguments)]
fn paint_quick_access_row(
    mut painter: Option<&mut VectorPainter>,
    scene: &mut PageScene,
    styled: &mut Vec<StyledLabel>,
    state: &ShellState,
    content_rect: PixelRect,
    y: u32,
    palette: &ShellPalette,
    accent: [u8; 4],
) {
    let links: Vec<_> = state.bookmarks.iter().take(MAX_QUICK_LINKS).collect();
    if links.is_empty() {
        push_centered_label(
            styled,
            content_rect,
            y.saturating_add(8),
            13.0,
            UiFont::Regular,
            palette.text_muted,
            "No bookmarks yet — save a page to see quick links here",
        );
        return;
    }

    let count = links.len() as u32;
    let total_gaps = CARD_GAP_X * count.saturating_sub(1);
    let avail_w = content_rect
        .width
        .saturating_sub(SEARCH_MARGIN_X + total_gaps);
    let card_w = CARD_DEFAULT_W.min(avail_w / count);
    if card_w < 80 {
        return;
    }
    let row_w = card_w * count + total_gaps;
    let start_x = content_rect
        .x
        .saturating_add(content_rect.width.saturating_sub(row_w) / 2);

    for (idx, bm) in links.iter().enumerate() {
        let card_x = start_x.saturating_add((idx as u32) * (card_w + CARD_GAP_X));
        let rect = PixelRect {
            x: card_x,
            y,
            width: card_w,
            height: CARD_H,
        };
        if let Some(p) = painter.as_deref_mut() {
            p.fill_rounded_rect(rect, CARD_RADIUS, palette.panel);
            p.stroke_rounded_rect(rect, CARD_RADIUS, 1.0, palette.divider);
            let icon_cx = f64::from(card_x + CARD_PAD_X) + CARD_ICON_SIZE * 0.5;
            let icon_cy = f64::from(y) + f64::from(CARD_H) * 0.5;
            draw_icon(
                p,
                UiIcon::Star,
                icon_cx,
                icon_cy,
                CARD_ICON_SIZE,
                ICON_STROKE,
                accent,
            );
        }

        let text_x = card_x.saturating_add(CARD_PAD_X + CARD_ICON_SIZE as u32 + 12);
        let text_max_w = card_x
            .saturating_add(card_w)
            .saturating_sub(12)
            .saturating_sub(text_x);
        let title_y = vertical_center_text_y(y.saturating_add(14), 20, 12.5, UiFont::Medium);
        let domain_y = vertical_center_text_y(y.saturating_add(36), 16, 11.0, UiFont::Regular);

        let title = if bm.title.is_empty() {
            url_host(&bm.url)
        } else {
            bm.title.as_str()
        };
        push_styled(
            styled,
            text_x,
            title_y,
            text_max_w,
            12.5,
            UiFont::Medium,
            palette.text,
            title,
        );
        push_styled(
            styled,
            text_x,
            domain_y,
            text_max_w,
            11.0,
            UiFont::Regular,
            palette.text_muted,
            url_host(&bm.url),
        );
        scene.hit(
            rect,
            InternalHitTarget::NavigateUrl {
                url: bm.url.clone(),
                title: title.to_owned(),
            },
        );
    }
}
