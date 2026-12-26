//! Hit-testing and click dispatch for painted toolbar/sidebar controls, popovers, and dialogs.

use crate::model::ShellState;

use super::layout::{PixelRect, ShellLayout};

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
pub(super) const POPOVER_PAD_PX: u32 = 7;
pub(super) const POPOVER_HEADER_H_PX: u32 = 34;
pub(super) const POPOVER_ROW_H_PX: u32 = 37;
pub(super) const POPOVER_SEP_H_PX: u32 = 9;

fn centered_btn_rect(cx: u32, cy: u32, size: u32) -> PixelRect {
    let half = size / 2;
    PixelRect {
        x: cx.saturating_sub(half),
        y: cy.saturating_sub(half),
        width: size,
        height: size,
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
    if expanded {
        let slot_w = (foot.width / 4).max(1);
        rects.sidebar_overview = Some(PixelRect {
            x: foot.x,
            y: foot.y,
            width: slot_w,
            height: foot.height,
        });
        rects.sidebar_bookmarks = Some(PixelRect {
            x: foot.x.saturating_add(slot_w),
            y: foot.y,
            width: slot_w,
            height: foot.height,
        });
        rects.sidebar_downloads = Some(PixelRect {
            x: foot.x.saturating_add(slot_w * 2),
            y: foot.y,
            width: slot_w,
            height: foot.height,
        });
        rects.sidebar_settings = Some(PixelRect {
            x: foot.x.saturating_add(slot_w * 3),
            y: foot.y,
            width: foot.width.saturating_sub(slot_w * 3),
            height: foot.height,
        });
    } else {
        let y0 = foot.y.saturating_add(6);
        let usable_h = foot.height.saturating_sub(8);
        let slot_h = (usable_h / 4).max(1);
        rects.sidebar_overview = Some(PixelRect {
            x: foot.x,
            y: y0,
            width: foot.width,
            height: slot_h,
        });
        rects.sidebar_bookmarks = Some(PixelRect {
            x: foot.x,
            y: y0.saturating_add(slot_h),
            width: foot.width,
            height: slot_h,
        });
        rects.sidebar_downloads = Some(PixelRect {
            x: foot.x,
            y: y0.saturating_add(slot_h * 2),
            width: foot.width,
            height: slot_h,
        });
        rects.sidebar_settings = Some(PixelRect {
            x: foot.x,
            y: y0.saturating_add(slot_h * 3),
            width: foot.width,
            height: usable_h.saturating_sub(slot_h * 3),
        });
    }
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

/// Actionable row matched inside an open popover menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PopoverHit {
    /// Row index inside [`crate::popovers::MenuSpec::rows`].
    pub row_index: usize,
    /// Action, dialog, or submenu target identifier.
    pub target: &'static str,
    /// True when the row is declared as a nested submenu.
    pub is_submenu: bool,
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
        "extensions-pop" => {
            let anchor = if non_empty(layout.layout_toggle_button) {
                layout.layout_toggle_button
            } else {
                right_toolbar_btn
            };
            (anchor, false, true)
        }
        "identity" | "permission" | "autofill" | "search-options" | "tooltip" => {
            let anchor = layout
                .home_button
                .filter(|&r| non_empty(r))
                .unwrap_or_else(|| PixelRect {
                    x: layout.omnibox.x.saturating_add(12),
                    y: layout.omnibox.y.saturating_add(8),
                    width: 28,
                    height: layout.omnibox.height.saturating_sub(16).max(20),
                });
            (anchor, false, false)
        }
        _ => (right_toolbar_btn, false, true),
    }
}

/// Compute the rendered logical rectangle for `active_id` when it names a known popover menu.
#[must_use]
pub fn active_popover_rect(active_id: &str, layout: &ShellLayout) -> Option<PixelRect> {
    let spec = crate::popovers::menu_spec(active_id)?;
    let (anchor_rect, open_upward, align_right) = popover_anchor_for_id(active_id, layout);
    let anchor = crate::popovers::PopoverAnchor {
        x: anchor_rect.x,
        y: anchor_rect.y,
        w: anchor_rect.width,
        h: anchor_rect.height,
    };
    let (pop_w, pop_h) = crate::popovers::measure_menu(&spec);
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

/// Hit-test a logical coordinate `(x, y)` against the rows of an open popover menu.
#[must_use]
pub fn hit_test_popover(
    active_id: &str,
    layout: &ShellLayout,
    x: f32,
    y: f32,
) -> Option<PopoverHit> {
    let spec = crate::popovers::menu_spec(active_id)?;
    let rect = active_popover_rect(active_id, layout)?;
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
        match *row {
            crate::popovers::MenuRowKind::Action {
                target, submenu, ..
            } => {
                let row_rect = PixelRect {
                    x: inner_x,
                    y: cursor_y,
                    width: inner_w,
                    height: POPOVER_ROW_H_PX,
                };
                if row_rect.contains(x, y) {
                    return Some(PopoverHit {
                        row_index,
                        target,
                        is_submenu: submenu,
                    });
                }
                cursor_y = cursor_y.saturating_add(POPOVER_ROW_H_PX);
            }
            crate::popovers::MenuRowKind::Separator => {
                cursor_y = cursor_y.saturating_add(POPOVER_SEP_H_PX);
            }
        }
    }
    None
}

/// Hit target inside an open modal dialog surface.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModalDialogHit {
    /// Cancel / dismiss button.
    Cancel,
    /// Primary confirmation button.
    Primary,
    /// Click outside the dialog action buttons (swallowed by modal scrim).
    Outside,
}

/// Hit-test a logical coordinate `(x, y)` against the active modal dialog's buttons.
#[must_use]
pub fn hit_test_modal_dialog(
    state: &ShellState,
    viewport: PixelRect,
    x: f32,
    y: f32,
) -> Option<ModalDialogHit> {
    let id = state.modal_dialog.active_id()?;
    let spec = crate::dialog_specs::dialog_spec(id)?;
    let safety = state.modal_dialog.effective_safety(&spec);
    let dlg = crate::dialogs::compute_dialog_layout(viewport, &spec, safety);
    if dlg.primary_btn.contains(x, y) {
        Some(ModalDialogHit::Primary)
    } else if dlg.cancel_btn.contains(x, y) {
        Some(ModalDialogHit::Cancel)
    } else {
        Some(ModalDialogHit::Outside)
    }
}

/// Outcome of handling a left-click on a toolbar/sidebar control, popover, or modal dialog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ChromeControlOutcome {
    None,
    Redraw,
    Command(axp_browser_proto::ShellControlCommand),
}

fn open_pop(state: &mut ShellState, id: &'static str) -> ChromeControlOutcome {
    state.popovers.open(id);
    ChromeControlOutcome::Redraw
}

/// Dispatch a left-click on a painted toolbar or sidebar [`ShellControlHit`].
pub(crate) fn apply_chrome_control_click(
    state: &mut ShellState,
    hit: ShellControlHit,
) -> ChromeControlOutcome {
    use axp_browser_proto::ShellControlCommand as Cmd;
    let tab_id = state.active_workspace().and_then(|w| w.active_tab_id);
    match hit {
        ShellControlHit::Back => tab_id.map_or(ChromeControlOutcome::None, |tab_id| {
            ChromeControlOutcome::Command(Cmd::Back { tab_id })
        }),
        ShellControlHit::Forward => tab_id.map_or(ChromeControlOutcome::None, |tab_id| {
            ChromeControlOutcome::Command(Cmd::Forward { tab_id })
        }),
        ShellControlHit::Reload => tab_id.map_or(ChromeControlOutcome::None, |tab_id| {
            ChromeControlOutcome::Command(Cmd::Reload { tab_id })
        }),
        ShellControlHit::SiteIdentity => open_pop(state, "identity"),
        ShellControlHit::BookmarkStar | ShellControlHit::SidebarBookmarks => {
            open_pop(state, "bookmark-menu")
        }
        ShellControlHit::SplitPaneToggle => ChromeControlOutcome::Redraw,
        ShellControlHit::Extensions => open_pop(state, "extensions-pop"),
        ShellControlHit::AppMenu => open_pop(state, "menu"),
        ShellControlHit::SidebarToggle => {
            state.sidebar_mode = match state.sidebar_mode {
                axp_browser_ui::SidebarMode::VerticalExpanded => {
                    axp_browser_ui::SidebarMode::VerticalCompact
                }
                _ => axp_browser_ui::SidebarMode::VerticalExpanded,
            };
            ChromeControlOutcome::Redraw
        }
        ShellControlHit::SpaceSwitcher => open_pop(state, "space"),
        ShellControlHit::SidebarOverview => {
            state.open_home();
            ChromeControlOutcome::Redraw
        }
        ShellControlHit::SidebarDownloads => open_pop(state, "downloads-pop"),
        ShellControlHit::SidebarSettings => {
            crate::internal_pages::open_or_focus_settings(state);
            ChromeControlOutcome::Redraw
        }
    }
}

/// Dispatch a left-click against the currently open popover menu stack.
pub(crate) fn apply_popover_left_click(
    state: &mut ShellState,
    layout: &ShellLayout,
    x: f32,
    y: f32,
) -> ChromeControlOutcome {
    let Some(active_id) = state.popovers.active_id() else {
        return ChromeControlOutcome::None;
    };
    let Some(hit) = hit_test_popover(active_id, layout, x, y) else {
        state.popovers.dismiss_all();
        return ChromeControlOutcome::Redraw;
    };
    if hit.is_submenu || crate::popovers::menu_spec(hit.target).is_some() {
        state.popovers.open_submenu(hit.target);
        return ChromeControlOutcome::Redraw;
    }
    state.popovers.dismiss_all();
    if crate::dialog_specs::dialog_spec(hit.target).is_some() {
        let _ = state.modal_dialog.open(hit.target);
        return ChromeControlOutcome::Redraw;
    }
    apply_popover_action(state, hit.target)
}

fn apply_popover_action(state: &mut ShellState, target: &str) -> ChromeControlOutcome {
    use axp_browser_proto::ShellControlCommand as Cmd;
    let tab_id = state.active_workspace().and_then(|w| w.active_tab_id);
    match target {
        "new" => {
            state.open_tab("New Tab", "about:blank");
            ChromeControlOutcome::Command(Cmd::CreateTab { url: None })
        }
        "home" => {
            state.open_home();
            ChromeControlOutcome::Redraw
        }
        "back" => tab_id.map_or(ChromeControlOutcome::Redraw, |tab_id| {
            ChromeControlOutcome::Command(Cmd::Back { tab_id })
        }),
        "forward" => tab_id.map_or(ChromeControlOutcome::Redraw, |tab_id| {
            ChromeControlOutcome::Command(Cmd::Forward { tab_id })
        }),
        "reload" => tab_id.map_or(ChromeControlOutcome::Redraw, |tab_id| {
            ChromeControlOutcome::Command(Cmd::Reload { tab_id })
        }),
        "close-tab" => tab_id.map_or(ChromeControlOutcome::Redraw, |tab_id| {
            ChromeControlOutcome::Command(Cmd::CloseTab { tab_id })
        }),
        "find" => {
            state.find_bar.open = true;
            ChromeControlOutcome::Redraw
        }
        "general"
        | "permissions"
        | "passwords"
        | "languages"
        | "engines"
        | "shortcuts"
        | "appearance"
        | "audit"
        | "storage-settings"
        | "performance-settings" => {
            crate::internal_pages::open_or_focus_settings(state);
            ChromeControlOutcome::Redraw
        }
        "paused" => ChromeControlOutcome::Command(Cmd::AgentControl {
            action: "pause".to_owned(),
        }),
        "takeover" => ChromeControlOutcome::Command(Cmd::AgentControl {
            action: "takeover".to_owned(),
        }),
        "disconnect" => ChromeControlOutcome::Command(Cmd::AgentControl {
            action: "disconnect".to_owned(),
        }),
        _ => ChromeControlOutcome::Redraw,
    }
}

/// Dispatch a left-click against the active modal dialog's Cancel/Confirm buttons.
pub(crate) fn apply_modal_dialog_left_click(
    state: &mut ShellState,
    viewport: PixelRect,
    x: f32,
    y: f32,
) -> ChromeControlOutcome {
    let Some(hit) = hit_test_modal_dialog(state, viewport, x, y) else {
        return ChromeControlOutcome::None;
    };
    match hit {
        ModalDialogHit::Cancel => {
            let _ = state.modal_dialog.handle_escape();
            ChromeControlOutcome::Redraw
        }
        ModalDialogHit::Primary => {
            let target_route = state
                .modal_dialog
                .active_id()
                .and_then(crate::dialog_specs::dialog_spec)
                .map(|s| s.target_route);
            state.modal_dialog.close();
            target_route.map_or(ChromeControlOutcome::Redraw, |route| {
                apply_popover_action(state, route)
            })
        }
        ModalDialogHit::Outside => ChromeControlOutcome::None,
    }
}
