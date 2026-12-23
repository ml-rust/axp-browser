//! Pure deterministic CPU RGBA8 scene compositor for browser chrome, web panes,
//! and active overlay layers.

use axp_browser_present::validate_canvas_budget;
use axp_browser_ui::{ChromeLayout, LayoutInput, PixelRect, compute_chrome_layout};
use serde::{Deserialize, Serialize};

use crate::error::CompositorError;

const COLOR_CHROME_LIGHT: [u8; 4] = [0xEE, 0xF0, 0xF4, 0xFF];
const COLOR_CHROME_DARK: [u8; 4] = [0x1E, 0x20, 0x26, 0xFF];
const COLOR_ACCENT_RAIL: [u8; 4] = [0x3B, 0x82, 0xF6, 0xFF];
const COLOR_SIDEBAR_LIGHT: [u8; 4] = [0xE2, 0xE6, 0xEE, 0xFF];
const COLOR_SIDEBAR_DARK: [u8; 4] = [0x26, 0x29, 0x31, 0xFF];
const COLOR_OMNIBOX_LIGHT: [u8; 4] = [0xFF, 0xFF, 0xFF, 0xFF];
const COLOR_OMNIBOX_DARK: [u8; 4] = [0x31, 0x35, 0x3F, 0xFF];
const COLOR_BUTTON_LIGHT: [u8; 4] = [0xC9, 0xD1, 0xDF, 0xFF];
const COLOR_BUTTON_DARK: [u8; 4] = [0x44, 0x4A, 0x57, 0xFF];
const COLOR_TAB_ACTIVE: [u8; 4] = [0x58, 0x82, 0xE8, 0xFF];
const COLOR_TAB_INACTIVE: [u8; 4] = [0xB8, 0xC0, 0xCE, 0xFF];
const COLOR_CONTENT_FALLBACK: [u8; 4] = [0xFA, 0xFB, 0xFC, 0xFF];
const COLOR_DEVTOOLS_BG: [u8; 4] = [0x24, 0x27, 0x2E, 0xFF];
const COLOR_DEVTOOLS_TAB: [u8; 4] = [0x3E, 0x44, 0x52, 0xFF];
const COLOR_POPOVER_BG: [u8; 4] = [0xF4, 0xF6, 0xFA, 0xFF];
const COLOR_BANNER_AGENT: [u8; 4] = [0xF5, 0x9E, 0x0B, 0xFF];
const COLOR_OVERLAY_MODAL: [u8; 4] = [0xDC, 0x26, 0x26, 0xFF];
const COLOR_OVERLAY_MENU: [u8; 4] = [0x16, 0xA3, 0x4A, 0xFF];
const COLOR_BORDER_DARK: [u8; 4] = [0x11, 0x13, 0x18, 0xFF];

/// Overlay surface category rendered above browser chrome and web panes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OverlayKind {
    /// Blocking modal dialog overlay.
    Modal,
    /// Popup context menu overlay.
    ContextMenu,
}

/// Active overlay rectangle composited above chrome and web pane pixels.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OverlayLayer {
    /// Overlay category.
    pub kind: OverlayKind,
    /// Bounding rectangle in window coordinates.
    pub rect: PixelRect,
    /// Accessible title or label for the overlay.
    pub label: String,
    /// Optional explicit RGBA8 fill color override; defaults to a distinct per-kind color.
    pub fill_rgba: Option<[u8; 4]>,
}

/// Decoded RGBA8 surface backing a single web pane inside the compositor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebPaneSurface {
    /// Identifier of the tab owning this surface.
    pub tab_id: u64,
    /// Surface width in pixels.
    pub width: u32,
    /// Surface height in pixels.
    pub height: u32,
    /// Row-major RGBA8 pixel buffer of length `width * height * 4`.
    pub rgba: Vec<u8>,
}

/// Input scene snapshot consumed by [`composite_frame`].
#[derive(Debug, Clone)]
pub struct CompositorFrameInput<'a> {
    /// Target window width in pixels.
    pub width: u32,
    /// Target window height in pixels.
    pub height: u32,
    /// Window-independent chrome layout description.
    pub layout_input: &'a LayoutInput,
    /// Rendered web pane surfaces indexed by `tab_id`.
    pub web_panes: &'a [WebPaneSurface],
    /// Active modal and context-menu overlay layers in back-to-front order.
    pub overlays: &'a [OverlayLayer],
    /// Monotonic frame revision copied into the output frame.
    pub frame_rev: u64,
}

/// Fully composited RGBA8 window frame together with its resolved [`ChromeLayout`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompositedFrame {
    /// Output frame width in pixels.
    pub width: u32,
    /// Output frame height in pixels.
    pub height: u32,
    /// Row-major RGBA8 pixel buffer of length `width * height * 4`.
    pub rgba: Vec<u8>,
    /// Resolved chrome and pane layout geometry for this frame.
    pub layout: ChromeLayout,
    /// Monotonic frame revision copied from [`CompositorFrameInput::frame_rev`].
    pub frame_rev: u64,
}

/// Composite chrome regions, web pane surfaces, and active overlays into an RGBA8 frame.
pub fn composite_frame(
    input: &CompositorFrameInput<'_>,
) -> Result<CompositedFrame, CompositorError> {
    let bytes = validate_canvas_budget(input.width, input.height).map_err(|err| {
        CompositorError::BudgetExceeded {
            width: input.width,
            height: input.height,
            reason: err.to_string(),
        }
    })?;
    let expected_len = usize::try_from(bytes).map_err(|_| CompositorError::BudgetExceeded {
        width: input.width,
        height: input.height,
        reason: "frame buffer size overflows usize".to_owned(),
    })?;

    let layout = compute_chrome_layout(input.layout_input, input.width, input.height);
    let bg = if input.layout_input.theme_dark {
        COLOR_CHROME_DARK
    } else {
        COLOR_CHROME_LIGHT
    };

    let mut rgba = vec![0u8; expected_len];
    fill_rect(
        &mut rgba,
        input.width,
        input.height,
        PixelRect {
            x: 0,
            y: 0,
            width: input.width,
            height: input.height,
        },
        bg,
    );

    paint_chrome_regions(
        &mut rgba,
        input.width,
        input.height,
        &layout,
        input.layout_input,
    );
    paint_web_panes(
        &mut rgba,
        input.width,
        input.height,
        &layout,
        input.web_panes,
    )?;
    paint_devtools(&mut rgba, input.width, input.height, &layout);
    paint_profile_popover(&mut rgba, input.width, input.height, &layout);
    paint_overlays(&mut rgba, input.width, input.height, input.overlays);

    Ok(CompositedFrame {
        width: input.width,
        height: input.height,
        rgba,
        layout,
        frame_rev: input.frame_rev,
    })
}

fn paint_chrome_regions(
    buf: &mut [u8],
    frame_w: u32,
    frame_h: u32,
    layout: &ChromeLayout,
    input: &LayoutInput,
) {
    let dark = input.theme_dark;
    let sidebar_bg = if dark {
        COLOR_SIDEBAR_DARK
    } else {
        COLOR_SIDEBAR_LIGHT
    };
    let omnibox_bg = if dark {
        COLOR_OMNIBOX_DARK
    } else {
        COLOR_OMNIBOX_LIGHT
    };
    let button_bg = if dark {
        COLOR_BUTTON_DARK
    } else {
        COLOR_BUTTON_LIGHT
    };

    fill_rect(buf, frame_w, frame_h, layout.accent_rail, COLOR_ACCENT_RAIL);
    if let Some(sidebar) = layout.sidebar {
        fill_rect(buf, frame_w, frame_h, sidebar, sidebar_bg);
    }
    if let Some(strip) = layout.top_tab_strip {
        fill_rect(buf, frame_w, frame_h, strip, sidebar_bg);
    }
    for (tab_id, rect) in &layout.tab_rects {
        let is_active = input.tabs.iter().any(|t| t.tab_id == *tab_id && t.active);
        let color = if is_active {
            COLOR_TAB_ACTIVE
        } else {
            COLOR_TAB_INACTIVE
        };
        fill_rect(buf, frame_w, frame_h, *rect, color);
    }
    fill_rect(buf, frame_w, frame_h, layout.omnibox, omnibox_bg);
    fill_rect(buf, frame_w, frame_h, layout.theme_button, button_bg);
    fill_rect(buf, frame_w, frame_h, layout.settings_button, button_bg);
    if let Some(home) = layout.home_button {
        fill_rect(buf, frame_w, frame_h, home, button_bg);
    }
    fill_rect(buf, frame_w, frame_h, layout.new_tab_button, button_bg);
    fill_rect(
        buf,
        frame_w,
        frame_h,
        layout.layout_toggle_button,
        button_bg,
    );
    fill_rect(buf, frame_w, frame_h, layout.profile_button, button_bg);
    if let Some(banner) = layout.takeover_banner {
        fill_rect(buf, frame_w, frame_h, banner, COLOR_BANNER_AGENT);
    }
}

fn paint_web_panes(
    buf: &mut [u8],
    frame_w: u32,
    frame_h: u32,
    layout: &ChromeLayout,
    surfaces: &[WebPaneSurface],
) -> Result<(), CompositorError> {
    fill_rect(
        buf,
        frame_w,
        frame_h,
        layout.content,
        COLOR_CONTENT_FALLBACK,
    );
    for (tab_id, rect) in &layout.panes {
        if let Some(surface) = surfaces.iter().find(|s| s.tab_id == *tab_id) {
            blit_surface(buf, frame_w, frame_h, *rect, surface)?;
        }
    }
    Ok(())
}

fn paint_devtools(buf: &mut [u8], frame_w: u32, frame_h: u32, layout: &ChromeLayout) {
    if let Some(dock) = layout.devtools_dock {
        fill_rect(buf, frame_w, frame_h, dock, COLOR_DEVTOOLS_BG);
        for (_, tab_rect) in &layout.devtools_tab_rects {
            fill_rect(buf, frame_w, frame_h, *tab_rect, COLOR_DEVTOOLS_TAB);
        }
    }
}

fn paint_profile_popover(buf: &mut [u8], frame_w: u32, frame_h: u32, layout: &ChromeLayout) {
    if let Some(popover) = layout.profile_switcher_popover {
        fill_rect(buf, frame_w, frame_h, popover, COLOR_POPOVER_BG);
        stroke_rect(buf, frame_w, frame_h, popover, COLOR_BORDER_DARK);
        for (_, row_rect) in &layout.profile_switcher_rows {
            fill_rect(buf, frame_w, frame_h, *row_rect, COLOR_BUTTON_LIGHT);
        }
    }
}

fn paint_overlays(buf: &mut [u8], frame_w: u32, frame_h: u32, overlays: &[OverlayLayer]) {
    for overlay in overlays {
        let color = overlay.fill_rgba.unwrap_or(match overlay.kind {
            OverlayKind::Modal => COLOR_OVERLAY_MODAL,
            OverlayKind::ContextMenu => COLOR_OVERLAY_MENU,
        });
        fill_rect(buf, frame_w, frame_h, overlay.rect, color);
        stroke_rect(buf, frame_w, frame_h, overlay.rect, COLOR_BORDER_DARK);
    }
}

fn blit_surface(
    dst: &mut [u8],
    dst_w: u32,
    dst_h: u32,
    rect: PixelRect,
    surface: &WebPaneSurface,
) -> Result<(), CompositorError> {
    let expected = (surface.width as usize)
        .checked_mul(surface.height as usize)
        .and_then(|p| p.checked_mul(4))
        .ok_or_else(|| {
            CompositorError::InvalidTarget(format!(
                "tab {} surface dimensions overflow",
                surface.tab_id
            ))
        })?;
    if surface.rgba.len() != expected {
        return Err(CompositorError::InvalidTarget(format!(
            "tab {} surface buffer length mismatch: expected {expected}, got {}",
            surface.tab_id,
            surface.rgba.len()
        )));
    }
    let copy_w = rect
        .width
        .min(surface.width)
        .min(dst_w.saturating_sub(rect.x));
    let copy_h = rect
        .height
        .min(surface.height)
        .min(dst_h.saturating_sub(rect.y));
    let row_bytes = (copy_w as usize).saturating_mul(4);
    let src_stride = (surface.width as usize).saturating_mul(4);
    let dst_stride = (dst_w as usize).saturating_mul(4);
    let dst_x_off = (rect.x as usize).saturating_mul(4);

    for row in 0..copy_h as usize {
        let src_start = row * src_stride;
        let dst_start = (rect.y as usize + row) * dst_stride + dst_x_off;
        if let (Some(src_slice), Some(dst_slice)) = (
            surface.rgba.get(src_start..src_start + row_bytes),
            dst.get_mut(dst_start..dst_start + row_bytes),
        ) {
            dst_slice.copy_from_slice(src_slice);
        }
    }
    Ok(())
}

fn fill_rect(buf: &mut [u8], frame_w: u32, frame_h: u32, rect: PixelRect, color: [u8; 4]) {
    let x0 = rect.x.min(frame_w);
    let y0 = rect.y.min(frame_h);
    let x1 = rect.x.saturating_add(rect.width).min(frame_w);
    let y1 = rect.y.saturating_add(rect.height).min(frame_h);
    if x0 >= x1 || y0 >= y1 {
        return;
    }

    let stride = (frame_w as usize).saturating_mul(4);
    for y in y0..y1 {
        let row_start = (y as usize) * stride;
        for x in x0..x1 {
            let off = row_start + (x as usize) * 4;
            if let Some(px) = buf.get_mut(off..off + 4) {
                px.copy_from_slice(&color);
            }
        }
    }
}

fn stroke_rect(buf: &mut [u8], frame_w: u32, frame_h: u32, rect: PixelRect, color: [u8; 4]) {
    if !rect.is_non_empty() {
        return;
    }
    fill_rect(
        buf,
        frame_w,
        frame_h,
        PixelRect {
            x: rect.x,
            y: rect.y,
            width: rect.width,
            height: 1,
        },
        color,
    );
    fill_rect(
        buf,
        frame_w,
        frame_h,
        PixelRect {
            x: rect.x,
            y: rect.y.saturating_add(rect.height.saturating_sub(1)),
            width: rect.width,
            height: 1,
        },
        color,
    );
    fill_rect(
        buf,
        frame_w,
        frame_h,
        PixelRect {
            x: rect.x,
            y: rect.y,
            width: 1,
            height: rect.height,
        },
        color,
    );
    fill_rect(
        buf,
        frame_w,
        frame_h,
        PixelRect {
            x: rect.x.saturating_add(rect.width.saturating_sub(1)),
            y: rect.y,
            width: 1,
            height: rect.height,
        },
        color,
    );
}
