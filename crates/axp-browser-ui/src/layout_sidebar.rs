//! Sidebar, top tab strip, and tab-pill layout geometry helpers.

use crate::layout::{
    SIDEBAR_BREAKPOINT_NARROW_PX, SIDEBAR_NARROW_PX, SIDEBAR_RAIL_PX, SIDEBAR_WIDE_PX,
    TOOLBAR_HEIGHT_PX,
};
use crate::layout_types::{PixelRect, SidebarMode, TabLayoutItem};

const TAB_STRIP_HEIGHT: u32 = 40;
const TAB_PILL_H: u32 = 38;
const TAB_PILL_GAP: u32 = 2;
const NEW_TAB_PILL_H: u32 = 36;
const NEW_TAB_TOP_GAP: u32 = 6;
const SECTION_LABEL_H: u32 = 22;
const SPACE_SWITCHER_H: u32 = 43;
const SIDEBAR_TABLIST_TOP_GAP: u32 = 8;
const SIDEBAR_FOOT_H: u32 = 40;
const SIDEBAR_FOOT_RAIL_H: u32 = 142;
const SIDEBAR_FOOT_GAP: u32 = 4;
const PROFILE_SWITCHER_H: u32 = 43;

pub(crate) struct SidebarLayout {
    pub(crate) sidebar: Option<PixelRect>,
    pub(crate) top_tab_strip: Option<PixelRect>,
    pub(crate) tab_rects: Vec<(u64, PixelRect)>,
    pub(crate) new_tab_button: PixelRect,
    pub(crate) profile_button: Option<PixelRect>,
    pub(crate) col_x: u32,
    pub(crate) col_y: u32,
    pub(crate) col_w: u32,
    pub(crate) col_h: u32,
}

fn sidebar_pad_x(window_w: u32, expanded: bool) -> u32 {
    if expanded && window_w > SIDEBAR_BREAKPOINT_NARROW_PX {
        13
    } else {
        8
    }
}

fn sidebar_pad_bottom(window_w: u32, expanded: bool) -> u32 {
    if expanded && window_w > SIDEBAR_BREAKPOINT_NARROW_PX {
        12
    } else {
        8
    }
}

/// Compute the space-switcher pill rectangle immediately below the 56px sidebar header row.
#[must_use]
pub fn sidebar_space_switcher_rect(sidebar: PixelRect, window_w: u32) -> Option<PixelRect> {
    let expanded = sidebar.width > SIDEBAR_RAIL_PX;
    let pad_x = sidebar_pad_x(window_w, expanded).min(sidebar.width / 4);
    let inner_w = sidebar.width.saturating_sub(pad_x.saturating_mul(2));
    if inner_w == 0 || sidebar.height < TOOLBAR_HEIGHT_PX.saturating_add(SPACE_SWITCHER_H) {
        return None;
    }
    Some(PixelRect {
        x: sidebar.x.saturating_add(pad_x),
        y: sidebar.y.saturating_add(TOOLBAR_HEIGHT_PX),
        width: inner_w,
        height: SPACE_SWITCHER_H,
    })
}

/// Compute the 4-icon footer bar (`overview`, `bookmarks`, `downloads`, `settings`)
/// positioned directly above the bottom profile switcher in a vertical sidebar.
#[must_use]
pub fn sidebar_foot_rect(sidebar: PixelRect, expanded: bool, window_w: u32) -> Option<PixelRect> {
    let pad_x = sidebar_pad_x(window_w, expanded).min(sidebar.width / 4);
    let pad_b = sidebar_pad_bottom(window_w, expanded);
    let inner_w = sidebar.width.saturating_sub(pad_x.saturating_mul(2));
    let foot_h = if expanded {
        SIDEBAR_FOOT_H
    } else {
        SIDEBAR_FOOT_RAIL_H
    };
    let reserved_below = pad_b
        .saturating_add(PROFILE_SWITCHER_H)
        .saturating_add(SIDEBAR_FOOT_GAP);
    let needed_h = TOOLBAR_HEIGHT_PX
        .saturating_add(foot_h)
        .saturating_add(reserved_below);
    if inner_w == 0 || sidebar.height < needed_h {
        return None;
    }
    let y = sidebar
        .y
        .saturating_add(sidebar.height)
        .saturating_sub(reserved_below.saturating_add(foot_h));
    Some(PixelRect {
        x: sidebar.x.saturating_add(pad_x),
        y,
        width: inner_w,
        height: foot_h,
    })
}

pub(crate) fn layout_sidebar_and_tabs(
    mode: SidebarMode,
    tabs: &[TabLayoutItem],
    rail_w: u32,
    width: u32,
    height: u32,
) -> SidebarLayout {
    let avail_w = width.saturating_sub(rail_w);
    match mode {
        SidebarMode::VerticalExpanded | SidebarMode::VerticalCompact => layout_vertical_sidebar(
            mode == SidebarMode::VerticalExpanded,
            tabs,
            rail_w,
            avail_w,
            height,
        ),
        SidebarMode::TopTabStrip => layout_top_tab_strip(tabs, width, height),
        SidebarMode::AutoHide => SidebarLayout {
            sidebar: None,
            top_tab_strip: None,
            tab_rects: Vec::new(),
            new_tab_button: PixelRect::ZERO,
            profile_button: None,
            col_x: rail_w,
            col_y: 0,
            col_w: avail_w,
            col_h: height,
        },
    }
}

fn layout_vertical_sidebar(
    expanded: bool,
    tabs: &[TabLayoutItem],
    rail_w: u32,
    avail_w: u32,
    height: u32,
) -> SidebarLayout {
    let window_w = rail_w.saturating_add(avail_w);
    let target = if expanded {
        if window_w <= SIDEBAR_BREAKPOINT_NARROW_PX {
            SIDEBAR_NARROW_PX
        } else {
            SIDEBAR_WIDE_PX
        }
    } else {
        SIDEBAR_RAIL_PX
    };
    let sb_w = target.min(avail_w);
    let sidebar = PixelRect {
        x: rail_w,
        y: 0,
        width: sb_w,
        height,
    };
    let pad_x = sidebar_pad_x(window_w, expanded).min(sb_w / 4);
    let pad_b = sidebar_pad_bottom(window_w, expanded);
    let inner_w = sb_w.saturating_sub(pad_x.saturating_mul(2));

    let min_profile_h = TOOLBAR_HEIGHT_PX
        .saturating_add(PROFILE_SWITCHER_H)
        .saturating_add(pad_b);
    let profile_button = if inner_w > 0 && height >= min_profile_h {
        Some(PixelRect {
            x: sidebar.x.saturating_add(pad_x),
            y: sidebar
                .y
                .saturating_add(height)
                .saturating_sub(pad_b.saturating_add(PROFILE_SWITCHER_H)),
            width: inner_w,
            height: PROFILE_SWITCHER_H,
        })
    } else {
        Some(PixelRect::ZERO)
    };

    let space_sw = sidebar_space_switcher_rect(sidebar, window_w);
    let new_tab_button = if expanded
        && inner_w > 0
        && let Some(sw) = space_sw
    {
        let nt_y =
            sw.y.saturating_add(sw.height)
                .saturating_add(NEW_TAB_TOP_GAP);
        let max_y = sidebar_foot_rect(sidebar, expanded, window_w)
            .map_or(sidebar.y.saturating_add(height), |f| f.y);
        if nt_y.saturating_add(NEW_TAB_PILL_H) <= max_y {
            PixelRect {
                x: sidebar.x.saturating_add(pad_x),
                y: nt_y,
                width: inner_w,
                height: NEW_TAB_PILL_H,
            }
        } else {
            PixelRect::ZERO
        }
    } else {
        PixelRect::ZERO
    };

    let top_offset = if new_tab_button.is_non_empty() {
        new_tab_button
            .y
            .saturating_sub(sidebar.y)
            .saturating_add(new_tab_button.height)
            .saturating_add(SECTION_LABEL_H)
    } else if space_sw.is_some() {
        TOOLBAR_HEIGHT_PX
            .saturating_add(SPACE_SWITCHER_H)
            .saturating_add(SIDEBAR_TABLIST_TOP_GAP)
    } else {
        TOOLBAR_HEIGHT_PX
    };
    let bottom_limit = if let Some(foot) = sidebar_foot_rect(sidebar, expanded, window_w) {
        foot.y.saturating_sub(SIDEBAR_FOOT_GAP)
    } else if let Some(prof) = profile_button.filter(|r| r.is_non_empty()) {
        prof.y.saturating_sub(SIDEBAR_FOOT_GAP)
    } else {
        sidebar.y.saturating_add(height)
    };

    let tab_rects = layout_vertical_tab_pills(sidebar, tabs, top_offset, bottom_limit, pad_x);
    SidebarLayout {
        sidebar: Some(sidebar),
        top_tab_strip: None,
        tab_rects,
        new_tab_button,
        profile_button,
        col_x: rail_w.saturating_add(sb_w),
        col_y: 0,
        col_w: avail_w.saturating_sub(sb_w),
        col_h: height,
    }
}

fn layout_top_tab_strip(tabs: &[TabLayoutItem], width: u32, height: u32) -> SidebarLayout {
    let strip_h = TAB_STRIP_HEIGHT.min(height);
    let strip = PixelRect {
        x: 0,
        y: 0,
        width,
        height: strip_h,
    };
    let tab_rects = layout_horizontal_tab_pills(strip, tabs);
    let new_tab_button = if width >= 120 && strip_h >= 24 {
        PixelRect {
            x: strip.x.saturating_add(strip.width).saturating_sub(34),
            y: strip.y.saturating_add(strip_h.saturating_sub(26) / 2),
            width: 26,
            height: 26,
        }
    } else {
        PixelRect::ZERO
    };
    SidebarLayout {
        sidebar: None,
        top_tab_strip: Some(strip),
        tab_rects,
        new_tab_button,
        profile_button: None,
        col_x: 0,
        col_y: strip_h,
        col_w: width,
        col_h: height.saturating_sub(strip_h),
    }
}

fn layout_vertical_tab_pills(
    sidebar: PixelRect,
    tabs: &[TabLayoutItem],
    top_offset: u32,
    bottom_limit: u32,
    pad: u32,
) -> Vec<(u64, PixelRect)> {
    let pill_w = sidebar.width.saturating_sub(pad.saturating_mul(2));
    let mut y = sidebar.y.saturating_add(top_offset);
    let max_y = bottom_limit.min(sidebar.y.saturating_add(sidebar.height));
    let mut out = Vec::with_capacity(tabs.len());
    for tab in tabs {
        if pill_w == 0 || y >= max_y {
            break;
        }
        let h = TAB_PILL_H.min(max_y.saturating_sub(y));
        out.push((
            tab.tab_id,
            PixelRect {
                x: sidebar.x.saturating_add(pad),
                y,
                width: pill_w,
                height: h,
            },
        ));
        y = y.saturating_add(h).saturating_add(TAB_PILL_GAP);
    }
    out
}

fn layout_horizontal_tab_pills(strip: PixelRect, tabs: &[TabLayoutItem]) -> Vec<(u64, PixelRect)> {
    if tabs.is_empty() || strip.width == 0 || strip.height == 0 {
        return Vec::new();
    }
    let pad = 4u32;
    let count = u32::try_from(tabs.len()).unwrap_or(u32::MAX).max(1);
    let gaps = count.saturating_sub(1).saturating_mul(TAB_PILL_GAP);
    let usable_w = strip
        .width
        .saturating_sub(pad.saturating_mul(2))
        .saturating_sub(if strip.width >= 120 { 36 } else { 0 })
        .saturating_sub(gaps);
    let pill_w = (usable_w / count).clamp(1, 200).min(usable_w.max(1));
    let pill_h = strip.height.saturating_sub(pad.saturating_mul(2)).max(1);
    let max_x = strip.x.saturating_add(strip.width);
    let mut x = strip.x.saturating_add(pad);
    let mut out = Vec::with_capacity(tabs.len());
    for tab in tabs {
        if x >= max_x {
            break;
        }
        let w = pill_w.min(max_x.saturating_sub(x));
        out.push((
            tab.tab_id,
            PixelRect {
                x,
                y: strip
                    .y
                    .saturating_add(pad.min(strip.height.saturating_sub(1))),
                width: w,
                height: pill_h.min(strip.height),
            },
        ));
        x = x.saturating_add(w).saturating_add(TAB_PILL_GAP);
    }
    out
}
