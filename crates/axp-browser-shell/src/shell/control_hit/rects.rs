//! Logical-CSS hit rectangles and hit-testing for toolbar/sidebar controls, popovers, and dialogs.

use crate::model::ShellState;
use crate::shell::layout::{PixelRect, ShellLayout};

/// Interactive toolbar and sidebar icon control identified by hit-testing painted chrome rects.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellControlHit {
    /// Toolbar Back button (`ChevronLeft`).
    Back,
    /// Toolbar Forward button (`ChevronRight`).
    Forward,
    /// Toolbar Reload button (`Reload`).
    Reload,
    /// Address-bar leading site identity / lock button (`Globe` / `Shield`).
    SiteIdentity,
    /// Address-bar trailing bookmark star button (`Star`).
    BookmarkStar,
    /// Toolbar split-pane toggle button (`SplitPane`).
    SplitPaneToggle,
    /// Toolbar extensions button (`Puzzle`).
    Extensions,
    /// Toolbar overflow / app menu button (`Ellipsis`).
    AppMenu,
    /// Sidebar collapse/expand toggle button (`SidebarToggle`).
    SidebarToggle,
    /// Sidebar space switcher pill (`Mountain` / `ChevronsUpDown`).
    SpaceSwitcher,
    /// Sidebar footer overview / home button (`LayoutGrid`).
    SidebarOverview,
    /// Sidebar footer bookmarks button (`BookOpen`).
    SidebarBookmarks,
    /// Sidebar footer downloads button (`Download`).
    SidebarDownloads,
    /// Sidebar footer settings button (`Settings`).
    SidebarSettings,
}

/// Computed logical-pixel hit rectangles for painted toolbar and sidebar icon buttons.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ToolbarControlRects {
    /// Toolbar Back button rect, when nav group is visible.
    pub back: Option<PixelRect>,
    /// Toolbar Forward button rect, when nav group is visible.
    pub forward: Option<PixelRect>,
    /// Toolbar Reload button rect, when nav group is visible.
    pub reload: Option<PixelRect>,
    /// Omnibox leading site identity / lock icon rect.
    pub site_identity: Option<PixelRect>,
    /// Omnibox trailing bookmark star icon rect.
    pub bookmark_star: Option<PixelRect>,
    /// Toolbar right-group split-pane icon rect.
    pub split_pane: Option<PixelRect>,
    /// Toolbar right-group extensions icon rect.
    pub extensions: Option<PixelRect>,
    /// Toolbar right-group ellipsis app-menu icon rect.
    pub app_menu: Option<PixelRect>,
    /// Sidebar header collapse/expand toggle icon rect.
    pub sidebar_toggle: Option<PixelRect>,
    /// Sidebar space switcher pill rect.
    pub space_switcher: Option<PixelRect>,
    /// Sidebar footer overview icon rect.
    pub sidebar_overview: Option<PixelRect>,
    /// Sidebar footer bookmarks icon rect.
    pub sidebar_bookmarks: Option<PixelRect>,
    /// Sidebar footer downloads icon rect.
    pub sidebar_downloads: Option<PixelRect>,
    /// Sidebar footer settings icon rect.
    pub sidebar_settings: Option<PixelRect>,
}

const TOOLBAR_NAV_GROUP_W: u32 = 108;
const TOOLBAR_RIGHT_GROUP_W: u32 = 112;
const TOOLBAR_BTN_BOX_PX: u32 = 32;
pub(crate) const POPOVER_PAD_PX: u32 = 7;
pub(crate) const POPOVER_HEADER_H_PX: u32 = 34;
pub(crate) const POPOVER_ROW_H_PX: u32 = 37;
pub(crate) const POPOVER_SEP_H_PX: u32 = 9;

fn centered_btn_rect(cx: u32, cy: u32, size: u32) -> PixelRect {
    let half = size / 2;
    PixelRect {
        x: cx.saturating_sub(half),
        y: cy.saturating_sub(half),
        width: size,
        height: size,
    }
}

/// Compute the inner omnibox pill rect (excluding Back/Forward/Reload and right toolbar buttons).
#[must_use]
pub fn omnibox_pill_rect(layout: &ShellLayout) -> PixelRect {
    let bar = layout.omnibox;
    if bar.width == 0 || bar.height == 0 {
        return PixelRect::default();
    }
    let pad_x = 12u32.min(bar.width / 4);
    let pad_y = 10u32.min(bar.height / 4);
    let nav_offset = if bar.width >= 420 {
        TOOLBAR_NAV_GROUP_W
    } else {
        0
    };
    let show_top_profile = layout.sidebar.is_none() && layout.profile_button.is_non_empty();
    let right_anchor = if show_top_profile {
        layout.profile_button.x.saturating_sub(8)
    } else {
        bar.x.saturating_add(bar.width).saturating_sub(pad_x)
    };
    let right_reserved = if bar.width >= 320 {
        TOOLBAR_RIGHT_GROUP_W
    } else {
        0
    };
    let box_x = bar.x.saturating_add(pad_x).saturating_add(nav_offset);
    let right_limit = right_anchor.saturating_sub(right_reserved).max(box_x);
    PixelRect {
        x: box_x,
        y: bar.y.saturating_add(pad_y),
        width: right_limit.saturating_sub(box_x),
        height: bar.height.saturating_sub(pad_y.saturating_mul(2)),
    }
}

/// Compute hit rectangles matching the icon buttons painted by `toolbar.rs` and `sidebar.rs`.
#[must_use]
pub fn toolbar_control_rects(layout: &ShellLayout) -> ToolbarControlRects {
    let mut rects = ToolbarControlRects::default();
    fill_toolbar_control_rects(layout, &mut rects);
    fill_sidebar_control_rects(layout, &mut rects);
    rects
}

fn fill_toolbar_control_rects(layout: &ShellLayout, rects: &mut ToolbarControlRects) {
    let bar = layout.omnibox;
    if bar.width == 0 || bar.height == 0 {
        return;
    }
    let pad_x = 12u32.min(bar.width / 4);
    let pad_y = 10u32.min(bar.height / 4);
    let cy = bar.y.saturating_add(bar.height / 2);
    let show_nav = bar.width >= 420;
    let nav_offset = if show_nav { TOOLBAR_NAV_GROUP_W } else { 0 };
    if show_nav {
        rects.back = Some(centered_btn_rect(
            bar.x.saturating_add(24),
            cy,
            TOOLBAR_BTN_BOX_PX,
        ));
        rects.forward = Some(centered_btn_rect(
            bar.x.saturating_add(58),
            cy,
            TOOLBAR_BTN_BOX_PX,
        ));
        rects.reload = Some(centered_btn_rect(
            bar.x.saturating_add(92),
            cy,
            TOOLBAR_BTN_BOX_PX,
        ));
    }
    let show_top_profile = layout.sidebar.is_none() && layout.profile_button.is_non_empty();
    let right_anchor = if show_top_profile {
        layout.profile_button.x.saturating_sub(8)
    } else {
        bar.x.saturating_add(bar.width).saturating_sub(pad_x)
    };
    let right_reserved = if bar.width >= 320 {
        TOOLBAR_RIGHT_GROUP_W
    } else {
        0
    };
    let box_x = bar.x.saturating_add(pad_x).saturating_add(nav_offset);
    let right_limit = right_anchor.saturating_sub(right_reserved).max(box_x);
    let box_rect = PixelRect {
        x: box_x,
        y: bar.y.saturating_add(pad_y),
        width: right_limit.saturating_sub(box_x),
        height: bar.height.saturating_sub(pad_y.saturating_mul(2)),
    };
    if box_rect.width >= 32 && box_rect.height > 0 {
        rects.site_identity = Some(PixelRect {
            x: box_rect.x,
            y: box_rect.y,
            width: 32,
            height: box_rect.height,
        });
    }
    if box_rect.width >= 64 && box_rect.height > 0 {
        rects.bookmark_star = Some(PixelRect {
            x: box_rect.x.saturating_add(box_rect.width).saturating_sub(32),
            y: box_rect.y,
            width: 32,
            height: box_rect.height,
        });
    }
    if bar.width >= 320 {
        rects.split_pane = Some(centered_btn_rect(
            right_anchor.saturating_sub(86),
            cy,
            TOOLBAR_BTN_BOX_PX,
        ));
        rects.extensions = Some(centered_btn_rect(
            right_anchor.saturating_sub(52),
            cy,
            TOOLBAR_BTN_BOX_PX,
        ));
        rects.app_menu = Some(centered_btn_rect(
            right_anchor.saturating_sub(18),
            cy,
            TOOLBAR_BTN_BOX_PX,
        ));
    }
}

fn fill_sidebar_control_rects(layout: &ShellLayout, rects: &mut ToolbarControlRects) {
    let Some(sb) = layout.sidebar else {
        return;
    };
    let expanded = sb.width > 100;
    if sb.height >= axp_browser_ui::TOOLBAR_HEIGHT_PX {
        let header_cy = sb.y.saturating_add(axp_browser_ui::TOOLBAR_HEIGHT_PX / 2);
        let cx = if expanded {
            sb.x.saturating_add(sb.width.saturating_sub(24))
        } else {
            sb.x.saturating_add(sb.width / 2)
        };
        rects.sidebar_toggle = Some(centered_btn_rect(cx, header_cy, TOOLBAR_BTN_BOX_PX));
    }
    rects.space_switcher = axp_browser_ui::sidebar_space_switcher_rect(sb, layout.window_w);
    let Some(foot) = axp_browser_ui::sidebar_foot_rect(sb, expanded, layout.window_w) else {
        return;
    };
    let slots = if expanded {
        let w = (foot.width / 4).max(1);
        [
            PixelRect {
                x: foot.x,
                y: foot.y,
                width: w,
                height: foot.height,
            },
            PixelRect {
                x: foot.x + w,
                y: foot.y,
                width: w,
                height: foot.height,
            },
            PixelRect {
                x: foot.x + w * 2,
                y: foot.y,
                width: w,
                height: foot.height,
            },
            PixelRect {
                x: foot.x + w * 3,
                y: foot.y,
                width: foot.width.saturating_sub(w * 3),
                height: foot.height,
            },
        ]
    } else {
        let y0 = foot.y.saturating_add(6);
        let usable = foot.height.saturating_sub(8);
        let h = (usable / 4).max(1);
        [
            PixelRect {
                x: foot.x,
                y: y0,
                width: foot.width,
                height: h,
            },
            PixelRect {
                x: foot.x,
                y: y0 + h,
                width: foot.width,
                height: h,
            },
            PixelRect {
                x: foot.x,
                y: y0 + h * 2,
                width: foot.width,
                height: h,
            },
            PixelRect {
                x: foot.x,
                y: y0 + h * 3,
                width: foot.width,
                height: usable.saturating_sub(h * 3),
            },
        ]
    };
    rects.sidebar_overview = Some(slots[0]);
    rects.sidebar_bookmarks = Some(slots[1]);
    rects.sidebar_downloads = Some(slots[2]);
    rects.sidebar_settings = Some(slots[3]);
}

/// Hit-test a logical window coordinate `(x, y)` against painted toolbar and sidebar buttons.
#[must_use]
pub fn hit_test_shell_control(layout: &ShellLayout, x: f32, y: f32) -> Option<ShellControlHit> {
    let r = toolbar_control_rects(layout);
    let checks = [
        (r.back, ShellControlHit::Back),
        (r.forward, ShellControlHit::Forward),
        (r.reload, ShellControlHit::Reload),
        (r.site_identity, ShellControlHit::SiteIdentity),
        (r.bookmark_star, ShellControlHit::BookmarkStar),
        (r.split_pane, ShellControlHit::SplitPaneToggle),
        (r.extensions, ShellControlHit::Extensions),
        (r.app_menu, ShellControlHit::AppMenu),
        (r.sidebar_toggle, ShellControlHit::SidebarToggle),
        (r.space_switcher, ShellControlHit::SpaceSwitcher),
        (r.sidebar_overview, ShellControlHit::SidebarOverview),
        (r.sidebar_bookmarks, ShellControlHit::SidebarBookmarks),
        (r.sidebar_downloads, ShellControlHit::SidebarDownloads),
        (r.sidebar_settings, ShellControlHit::SidebarSettings),
    ];
    checks
        .into_iter()
        .find_map(|(rect, hit)| rect.filter(|rect| rect.contains(x, y)).map(|_| hit))
}

/// Resolve the anchor rectangle, vertical flip flag, and right-alignment flag for a popover ID.
#[must_use]
pub fn popover_anchor_for_id(active_id: &str, layout: &ShellLayout) -> (PixelRect, bool, bool) {
    let non_empty = |r: PixelRect| r.width > 0 && r.height > 0;
    let right_toolbar_btn = if non_empty(layout.omnibox) {
        PixelRect {
            x: layout.window_w.saturating_sub(42),
            y: layout.omnibox.y.saturating_add(8),
            width: 30,
            height: layout.omnibox.height.saturating_sub(16).max(20),
        }
    } else if non_empty(layout.settings_button) {
        layout.settings_button
    } else {
        layout.content
    };
    let sidebar_header = layout.sidebar.map(|sb| PixelRect {
        x: sb.x.saturating_add(8),
        y: sb.y.saturating_add(8),
        width: sb.width.saturating_sub(16).max(1),
        height: 32,
    });
    match active_id {
        "profile" | "profilekey" | "routing" => {
            let anchor = if non_empty(layout.profile_button) {
                layout.profile_button
            } else {
                right_toolbar_btn
            };
            (anchor, layout.sidebar.is_some(), false)
        }
        "space" => {
            let anchor = layout
                .sidebar
                .and_then(|sb| axp_browser_ui::sidebar_space_switcher_rect(sb, layout.window_w))
                .or(sidebar_header)
                .or_else(|| non_empty(layout.new_tab_button).then_some(layout.new_tab_button))
                .unwrap_or(right_toolbar_btn);
            (anchor, false, false)
        }
        "move" | "folder-menu" | "tab-menu" | "tab-hover" => {
            let anchor = sidebar_header
                .or_else(|| non_empty(layout.new_tab_button).then_some(layout.new_tab_button))
                .unwrap_or(right_toolbar_btn);
            (anchor, false, false)
        }
        "bookmark-menu" => {
            let controls = toolbar_control_rects(layout);
            if let Some(sb_bm) = controls.sidebar_bookmarks.filter(|&r| non_empty(r)) {
                (sb_bm, true, false)
            } else if let Some(star) = controls.bookmark_star.filter(|&r| non_empty(r)) {
                (star, false, true)
            } else {
                (right_toolbar_btn, false, true)
            }
        }
        "downloads-pop" => {
            let controls = toolbar_control_rects(layout);
            if let Some(sb_dl) = controls.sidebar_downloads.filter(|&r| non_empty(r)) {
                (sb_dl, true, false)
            } else {
                (right_toolbar_btn, false, true)
            }
        }
        "extensions-pop" => {
            let anchor = toolbar_control_rects(layout)
                .extensions
                .filter(|&r| non_empty(r))
                .unwrap_or(right_toolbar_btn);
            (anchor, false, true)
        }
        "identity" | "permission" | "autofill" | "search-options" | "tooltip" => {
            let anchor = toolbar_control_rects(layout)
                .site_identity
                .filter(|&r| non_empty(r))
                .unwrap_or_else(|| {
                    let pill = omnibox_pill_rect(layout);
                    PixelRect {
                        x: pill.x,
                        y: pill.y,
                        width: 28.min(pill.width),
                        height: pill.height.max(20),
                    }
                });
            (anchor, false, false)
        }
        _ => (right_toolbar_btn, false, true),
    }
}

/// Actionable row matched inside a live state-bound popover menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DynamicPopoverHit {
    /// Row index inside [`crate::popovers::DynamicMenuSpec::rows`].
    pub row_index: usize,
    /// Action, dialog, URL, or submenu target identifier.
    pub target: String,
    /// True when the row is declared as a nested submenu.
    pub is_submenu: bool,
}

/// Compute the rendered logical rectangle for `active_id` using live [`ShellState`].
#[must_use]
pub fn active_popover_rect_for_state(
    active_id: &str,
    state: &ShellState,
    layout: &ShellLayout,
) -> Option<PixelRect> {
    let spec = crate::popovers::menu_spec_for_state(active_id, state)?;
    let (anchor_rect, open_upward, align_right) = popover_anchor_for_id(active_id, layout);
    let anchor = crate::popovers::PopoverAnchor {
        x: anchor_rect.x,
        y: anchor_rect.y,
        w: anchor_rect.width,
        h: anchor_rect.height,
    };
    let (pop_w, pop_h) = crate::popovers::measure_dynamic_menu(&spec);
    Some(crate::popovers::position_popover_aligned(
        anchor,
        pop_w,
        pop_h,
        layout.window_w,
        layout.window_h,
        open_upward,
        align_right,
    ))
}

/// Hit-test a logical coordinate `(x, y)` against the rows of a live state-bound popover menu.
#[must_use]
pub fn hit_test_popover_for_state(
    active_id: &str,
    state: &ShellState,
    layout: &ShellLayout,
    x: f32,
    y: f32,
) -> Option<DynamicPopoverHit> {
    let spec = crate::popovers::menu_spec_for_state(active_id, state)?;
    let rect = active_popover_rect_for_state(active_id, state, layout)?;
    if !rect.contains(x, y) {
        return None;
    }
    let header_h = if spec.title.is_empty() || spec.id == "tooltip" {
        0
    } else {
        POPOVER_HEADER_H_PX
    };
    let inner_x = rect.x.saturating_add(POPOVER_PAD_PX);
    let inner_w = rect.width.saturating_sub(POPOVER_PAD_PX.saturating_mul(2));
    let mut cursor_y = rect
        .y
        .saturating_add(POPOVER_PAD_PX)
        .saturating_add(header_h);
    for (row_index, row) in spec.rows.iter().enumerate() {
        match row {
            crate::popovers::DynamicMenuRowKind::Action {
                target, submenu, ..
            } => {
                let row_rect = PixelRect {
                    x: inner_x,
                    y: cursor_y,
                    width: inner_w,
                    height: POPOVER_ROW_H_PX,
                };
                if row_rect.contains(x, y) {
                    return Some(DynamicPopoverHit {
                        row_index,
                        target: target.clone(),
                        is_submenu: *submenu,
                    });
                }
                cursor_y = cursor_y.saturating_add(POPOVER_ROW_H_PX);
            }
            crate::popovers::DynamicMenuRowKind::Separator => {
                cursor_y = cursor_y.saturating_add(POPOVER_SEP_H_PX);
            }
        }
    }
    None
}

/// Hit target inside an open modal dialog surface.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModalDialogHit {
    /// Interactive form field at 0-based field index.
    Field(usize),
    /// Cancel / dismiss button.
    Cancel,
    /// Primary confirmation button.
    Primary,
    /// Click outside the dialog action buttons (swallowed by modal scrim).
    Outside,
}

/// Hit-test a logical coordinate `(x, y)` against the active modal dialog's fields and buttons.
#[must_use]
pub fn hit_test_modal_dialog(
    state: &ShellState,
    viewport: PixelRect,
    x: f32,
    y: f32,
) -> Option<ModalDialogHit> {
    let id = state.modal_dialog.active_id()?;
    let base = crate::dialog_specs::dialog_spec(id)?;
    let spec = crate::dialogs::dialog_spec_for_state(id, state)?;
    let safety = state.modal_dialog.effective_safety(&base);
    let dlg = crate::dialogs::compute_dynamic_dialog_layout(viewport, &spec, safety);
    if dlg.primary_btn.contains(x, y) {
        return Some(ModalDialogHit::Primary);
    }
    if dlg.cancel_btn.contains(x, y) {
        return Some(ModalDialogHit::Cancel);
    }
    for (idx, field_rect) in crate::dialogs::compute_dialog_field_rects(&dlg, &spec.fields)
        .into_iter()
        .enumerate()
    {
        if field_rect.contains(x, y) {
            return Some(ModalDialogHit::Field(idx));
        }
    }
    Some(ModalDialogHit::Outside)
}
