//! Pure-Rust cross-OS browser chrome layout and hit-testing.

use crate::model::{PaneRect, ShellState};

pub use axp_browser_ui::{
    ChromeHitTarget as ShellHitTarget, ChromeLayout as ShellLayout, LayoutInput, PixelRect,
    ProfileRowInput, TabLayoutItem, hit_test_chrome as hit_test_shell,
};

/// Build a window-independent [`LayoutInput`] snapshot from [`ShellState`].
#[must_use]
pub fn layout_input_from_shell(state: &ShellState) -> LayoutInput {
    let tabs = state
        .active_workspace()
        .map(|ws| {
            ws.tabs
                .iter()
                .map(|tab| TabLayoutItem {
                    tab_id: tab.tab_id,
                    title: tab.title.clone(),
                    url: tab.url.clone(),
                    active: ws.active_tab_id == Some(tab.tab_id),
                    agent_active: tab.agent_active,
                })
                .collect()
        })
        .unwrap_or_default();

    let active_profile_name = state
        .active_profile()
        .map_or_else(|| "Default".to_owned(), |p| p.meta.display_name.clone());

    let profile_rows = state
        .filtered_profiles()
        .into_iter()
        .map(|meta| ProfileRowInput {
            id: meta.id.clone(),
            name: meta.display_name.clone(),
        })
        .collect();

    LayoutInput {
        window_id: 1,
        sidebar_mode: state.sidebar_mode,
        tabs,
        split_panes: None,
        show_home_button: state.settings.show_home_button,
        omnibox_text: state.omnibox.text.clone(),
        omnibox_focused: state.omnibox.focused,
        active_profile_name,
        profile_switcher_open: state.profile_switcher.open,
        profile_rows,
        profile_scroll_offset: state.profile_switcher.scroll_offset,
        devtools_open: state.devtools.open,
        devtools_active_tab: state.devtools.active_tab,
        theme_dark: state.settings.theme == axp_browser_proto::ThemePreference::Dark,
        revision: 0,
    }
}

/// Compute non-overlapping shell and pane rectangles for the given shell state and window size.
#[must_use]
pub fn compute_shell_layout(state: &ShellState, width: u32, height: u32) -> ShellLayout {
    let input = layout_input_from_shell(state);
    let mut layout = axp_browser_ui::compute_chrome_layout(&input, width, height);
    if state.devtools.open && layout.content.is_non_empty() {
        match state.devtools.dock {
            crate::devtools_suite::DevToolsDock::Right => {
                let dock_w = ((layout.content.width.saturating_mul(48)) / 100)
                    .clamp(380, 620)
                    .min(layout.content.width.saturating_sub(240));
                let dock_rect = PixelRect {
                    x: layout
                        .content
                        .x
                        .saturating_add(layout.content.width.saturating_sub(dock_w)),
                    y: layout.content.y,
                    width: dock_w,
                    height: layout.content.height,
                };
                layout.devtools_dock = Some(dock_rect);
                layout.devtools_tab_rects = devtools_tabs_for_dock(dock_rect);
            }
            crate::devtools_suite::DevToolsDock::Bottom => {
                if state.devtools.active_tab != axp_browser_ui::DevToolsTab::Dom
                    && layout.content.height >= 640
                {
                    let dock_h = ((layout.content.height.saturating_mul(46)) / 100)
                        .clamp(320, 440)
                        .min(layout.content.height.saturating_sub(180));
                    let dock_rect = PixelRect {
                        x: layout.content.x,
                        y: layout
                            .content
                            .y
                            .saturating_add(layout.content.height.saturating_sub(dock_h)),
                        width: layout.content.width,
                        height: dock_h,
                    };
                    layout.devtools_dock = Some(dock_rect);
                    layout.devtools_tab_rects = devtools_tabs_for_dock(dock_rect);
                } else if let Some(dock_rect) = layout.devtools_dock {
                    layout.devtools_tab_rects = devtools_tabs_for_dock(dock_rect);
                }
            }
            crate::devtools_suite::DevToolsDock::Detached => {
                let pad = 28u32;
                let dock_rect = PixelRect {
                    x: layout.content.x.saturating_add(pad),
                    y: layout.content.y.saturating_add(pad),
                    width: layout.content.width.saturating_sub(pad.saturating_mul(2)),
                    height: layout.content.height.saturating_sub(pad.saturating_mul(2)),
                };
                layout.devtools_dock = Some(dock_rect);
                layout.devtools_tab_rects = devtools_tabs_for_dock(dock_rect);
            }
        }
    }
    let pane_bounds = if let Some(dock) = layout.devtools_dock {
        match state.devtools.dock {
            crate::devtools_suite::DevToolsDock::Right => PixelRect {
                x: layout.content.x,
                y: layout.content.y,
                width: layout.content.width.saturating_sub(dock.width),
                height: layout.content.height,
            },
            crate::devtools_suite::DevToolsDock::Bottom => PixelRect {
                x: layout.content.x,
                y: layout.content.y,
                width: layout.content.width,
                height: layout.content.height.saturating_sub(dock.height),
            },
            crate::devtools_suite::DevToolsDock::Detached => layout.content,
        }
    } else {
        layout.content
    };
    if pane_bounds.is_non_empty()
        && let Some(tree) = state
            .active_workspace()
            .and_then(|ws| ws.split_layout.as_ref())
    {
        layout.panes = layout_split_panes(tree, pane_bounds);
    }
    if state.sidebar_mode == crate::model::SidebarMode::TopTabStrip
        && let Some(strip) = layout.top_tab_strip
    {
        clamp_top_tab_strip_rects(strip, &mut layout.tab_rects);
    }
    layout
}

const MIN_TOP_TAB_W_PX: u32 = 72;
const TOP_TAB_GAP_PX: u32 = 4;
const TOP_NEW_TAB_RESERVE_PX: u32 = 36;

fn clamp_top_tab_strip_rects(strip: PixelRect, tab_rects: &mut Vec<(u64, PixelRect)>) {
    let count = tab_rects.len() as u32;
    if count == 0 || strip.width <= TOP_NEW_TAB_RESERVE_PX {
        return;
    }
    let max_x = strip
        .x
        .saturating_add(strip.width)
        .saturating_sub(TOP_NEW_TAB_RESERVE_PX);
    let pad_x = 8u32;
    let start_x = strip.x.saturating_add(pad_x);
    let usable_w = max_x.saturating_sub(start_x);
    if usable_w == 0 {
        tab_rects.clear();
        return;
    }
    let total_gaps = TOP_TAB_GAP_PX.saturating_mul(count.saturating_sub(1));
    let raw_w = usable_w.saturating_sub(total_gaps) / count;
    let pill_w = raw_w.clamp(MIN_TOP_TAB_W_PX.min(usable_w), 220);
    let mut x = start_x;
    let mut kept = Vec::with_capacity(tab_rects.len());
    for &(tab_id, orig) in tab_rects.iter() {
        if x.saturating_add(pill_w) > max_x {
            break;
        }
        kept.push((
            tab_id,
            PixelRect {
                x,
                y: orig.y,
                width: pill_w,
                height: orig.height,
            },
        ));
        x = x.saturating_add(pill_w).saturating_add(TOP_TAB_GAP_PX);
    }
    *tab_rects = kept;
}

/// Maximum number of visible result rows rendered in the Command Palette overlay.
pub const COMMAND_PALETTE_MAX_ROWS: usize = 6;

/// Shared logical-CSS geometry for the Command Palette overlay card, search bar, and rows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandPaletteRects {
    /// Outer palette card bounds.
    pub card: PixelRect,
    /// Top search input bounds.
    pub search: PixelRect,
    /// Y coordinate of the horizontal divider below the search input.
    pub divider_y: u32,
    /// Height of each result row in logical CSS pixels.
    pub row_h: u32,
    /// Height of the bottom keyboard-hints footer in logical CSS pixels.
    pub footer_h: u32,
    /// Y coordinate of the top of the footer (rows do not extend past this).
    pub bottom_limit: u32,
    /// Bounding rectangle for each visible result row, in order.
    pub rows: Vec<PixelRect>,
}

/// Compute shared logical-CSS Command Palette geometry used by both hit-testing and painting.
#[must_use]
pub fn command_palette_rects(content: PixelRect, total_entries: usize) -> CommandPaletteRects {
    let visible_count = total_entries.min(COMMAND_PALETTE_MAX_ROWS);
    let (header_h, row_h, footer_h) = (44u32, 37u32, 36u32);
    let desired_h = 16 + header_h + (visible_count as u32) * row_h + footer_h;
    let pct_w = (content.width.saturating_mul(76) / 100).max(1);
    let w = 680u32
        .min(pct_w)
        .min(content.width.saturating_sub(16).max(1));
    let h = desired_h.min(content.height.saturating_sub(16).max(1));
    let card = PixelRect {
        x: content
            .x
            .saturating_add((content.width.saturating_sub(w)) / 2),
        y: content
            .y
            .saturating_add(12.min(content.height.saturating_sub(h))),
        width: w,
        height: h,
    };
    let search = PixelRect {
        x: card.x.saturating_add(8),
        y: card.y.saturating_add(8),
        width: card.width.saturating_sub(16),
        height: header_h.min(card.height.saturating_sub(16)),
    };
    let divider_y = search.y.saturating_add(search.height);
    let bottom_limit = card.y.saturating_add(card.height).saturating_sub(footer_h);
    let mut rows = Vec::with_capacity(visible_count);
    for idx in 0..visible_count {
        let ry = divider_y
            .saturating_add(4)
            .saturating_add((idx as u32) * row_h);
        if ry.saturating_add(row_h) > bottom_limit {
            break;
        }
        rows.push(PixelRect {
            x: card.x.saturating_add(8),
            y: ry,
            width: card.width.saturating_sub(16),
            height: row_h.saturating_sub(2),
        });
    }
    CommandPaletteRects {
        card,
        search,
        divider_y,
        row_h,
        footer_h,
        bottom_limit,
        rows,
    }
}

/// Logical-CSS hit rectangles for DevTools header action buttons.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DevToolsHeaderRects {
    /// Element picker (`Crosshair`) button (visible when `dock.width >= 160`).
    pub element_picker: PixelRect,
    /// Device emulation (`Smartphone`) toggle button (visible when `dock.width >= 160`).
    pub device_emulation: PixelRect,
    /// Dock position toggle button (`Bottom -> Right -> Detached`).
    pub dock_toggle: PixelRect,
    /// DevTools settings (`Settings`) button (visible when `dock.width >= 300`).
    pub settings: PixelRect,
    /// Close DevTools (`×`) button.
    pub close: PixelRect,
}

/// Compute hit rectangles for DevTools header action buttons matching `scene_devtools_find.rs`.
#[must_use]
pub fn devtools_header_rects(dock: PixelRect) -> DevToolsHeaderRects {
    if dock.width < 120 || dock.height == 0 {
        return DevToolsHeaderRects::default();
    }
    let header_h = 34u32.min(dock.height);
    let btn_size = 24u32.min(header_h);
    let btn_y = dock
        .y
        .saturating_add((header_h.saturating_sub(btn_size)) / 2);
    let (element_picker, device_emulation) = if dock.width >= 160 {
        (
            PixelRect {
                x: dock.x.saturating_add(18).saturating_sub(btn_size / 2),
                y: btn_y,
                width: btn_size,
                height: btn_size,
            },
            PixelRect {
                x: dock.x.saturating_add(44).saturating_sub(btn_size / 2),
                y: btn_y,
                width: btn_size,
                height: btn_size,
            },
        )
    } else {
        (PixelRect::default(), PixelRect::default())
    };
    let right = dock.x.saturating_add(dock.width);
    let close = PixelRect {
        x: right.saturating_sub(20 + btn_size / 2),
        y: btn_y,
        width: btn_size,
        height: btn_size,
    };
    let (dock_toggle, settings) = if dock.width >= 300 {
        (
            PixelRect {
                x: right.saturating_sub(76 + btn_size / 2),
                y: btn_y,
                width: btn_size,
                height: btn_size,
            },
            PixelRect {
                x: right.saturating_sub(48 + btn_size / 2),
                y: btn_y,
                width: btn_size,
                height: btn_size,
            },
        )
    } else {
        (
            PixelRect {
                x: right.saturating_sub(44 + btn_size / 2),
                y: btn_y,
                width: btn_size,
                height: btn_size,
            },
            PixelRect::default(),
        )
    };
    DevToolsHeaderRects {
        element_picker,
        device_emulation,
        dock_toggle,
        settings,
        close,
    }
}

fn devtools_tabs_for_dock(dock: PixelRect) -> Vec<(axp_browser_ui::DevToolsTab, PixelRect)> {
    const TABS: [axp_browser_ui::DevToolsTab; 8] = [
        axp_browser_ui::DevToolsTab::Dom,
        axp_browser_ui::DevToolsTab::Css,
        axp_browser_ui::DevToolsTab::Network,
        axp_browser_ui::DevToolsTab::Console,
        axp_browser_ui::DevToolsTab::Sources,
        axp_browser_ui::DevToolsTab::Performance,
        axp_browser_ui::DevToolsTab::Storage,
        axp_browser_ui::DevToolsTab::AxpSemantic,
    ];
    let left_pad = 72u32;
    let right_pad = 96u32;
    let usable = dock
        .width
        .saturating_sub(left_pad.saturating_add(right_pad));
    let slot_w = (usable / TABS.len() as u32).clamp(44, 92);
    let mut tx = dock.x.saturating_add(left_pad);
    let mut out = Vec::with_capacity(TABS.len());
    for tab in TABS {
        out.push((
            tab,
            PixelRect {
                x: tx,
                y: dock.y,
                width: slot_w,
                height: 34.min(dock.height),
            },
        ));
        tx = tx.saturating_add(slot_w);
    }
    out
}

fn layout_split_panes(tree: &crate::model::SplitNode, content: PixelRect) -> Vec<(u64, PixelRect)> {
    let bounds = PaneRect {
        x: content.x as f32,
        y: content.y as f32,
        width: content.width as f32,
        height: content.height as f32,
    };
    let c_right = content.x.saturating_add(content.width);
    let c_bottom = content.y.saturating_add(content.height);
    tree.layout_rects(bounds)
        .into_iter()
        .filter_map(|(tab_id, r)| {
            let x = (r.x.round().max(0.0) as u32).clamp(content.x, c_right);
            let y = (r.y.round().max(0.0) as u32).clamp(content.y, c_bottom);
            let x2 = ((r.x + r.width).round().max(0.0) as u32).clamp(x, c_right);
            let y2 = ((r.y + r.height).round().max(0.0) as u32).clamp(y, c_bottom);
            let w = x2.saturating_sub(x);
            let h = y2.saturating_sub(y);
            (w > 0 && h > 0).then_some((
                tab_id,
                PixelRect {
                    x,
                    y,
                    width: w,
                    height: h,
                },
            ))
        })
        .collect()
}

pub(crate) use super::control_hit::{
    ChromeControlOutcome, apply_chrome_control_click, apply_modal_dialog_left_click,
    apply_popover_left_click, hit_test_shell_control,
};
#[cfg(test)]
use super::control_hit::{
    POPOVER_HEADER_H_PX, POPOVER_PAD_PX, POPOVER_ROW_H_PX, POPOVER_SEP_H_PX, ShellControlHit,
    active_popover_rect_for_state, toolbar_control_rects,
};
#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::ShellError;
    use crate::model::{SidebarMode, SplitAxis, SplitNode};
    use crate::shell::paint::render_browser_frame;

    fn rects_overlap(a: PixelRect, b: PixelRect) -> bool {
        let a_r = a.x.saturating_add(a.width);
        let a_b = a.y.saturating_add(a.height);
        let b_r = b.x.saturating_add(b.width);
        let b_b = b.y.saturating_add(b.height);
        a.x < b_r && b.x < a_r && a.y < b_b && b.y < a_b
    }

    fn sample_pixel(buf: &[u8], width: u32, x: u32, y: u32) -> [u8; 4] {
        let idx = ((y * width + x) * 4) as usize;
        [buf[idx], buf[idx + 1], buf[idx + 2], buf[idx + 3]]
    }

    fn assert_sidebar_mode_layout(state: &mut ShellState, mode: SidebarMode) {
        state.sidebar_mode = mode;
        let layout = compute_shell_layout(state, 1024, 700);
        assert!(!rects_overlap(layout.accent_rail, layout.omnibox));
        assert!(!rects_overlap(layout.accent_rail, layout.content));
        assert!(!rects_overlap(layout.omnibox, layout.content));
        if let Some(sb) = layout.sidebar {
            assert!(!rects_overlap(layout.accent_rail, sb));
            assert!(!rects_overlap(sb, layout.omnibox));
            assert!(!rects_overlap(sb, layout.content));
        }
        for (_, tab_rect) in &layout.tab_rects {
            assert!(!rects_overlap(*tab_rect, layout.omnibox));
            assert!(!rects_overlap(*tab_rect, layout.content));
        }
        match mode {
            SidebarMode::AutoHide => {
                assert!(layout.sidebar.is_none());
                assert!(layout.top_tab_strip.is_none());
                assert!(layout.tab_rects.is_empty());
            }
            SidebarMode::TopTabStrip => {
                assert!(layout.sidebar.is_none());
                assert!(layout.top_tab_strip.is_some());
                assert_eq!(layout.accent_rail.width, 0);
                assert_eq!(layout.content.x, axp_browser_ui::CANVAS_INSET_PX);
                assert_eq!(layout.content.y, layout.omnibox.y + layout.omnibox.height);
                assert_eq!(
                    layout.content.width,
                    1024 - axp_browser_ui::CANVAS_INSET_PX * 2
                );
                assert_eq!(layout.tab_rects.len(), 2);
            }
            SidebarMode::VerticalExpanded | SidebarMode::VerticalCompact => {
                assert!(layout.sidebar.is_some());
                assert_eq!(layout.tab_rects.len(), 2);
            }
        }
    }

    #[test]
    fn all_sidebar_modes_compute_non_overlapping_regions() {
        let mut state = ShellState::new("default", Some("https://example.com"));
        state.apply_host_tab_sync(
            &[
                (10, "Example".to_owned(), "https://example.com".to_owned()),
                (11, "Docs".to_owned(), "https://docs.example.com".to_owned()),
            ],
            Some(11),
        );

        for mode in [
            SidebarMode::VerticalExpanded,
            SidebarMode::VerticalCompact,
            SidebarMode::TopTabStrip,
            SidebarMode::AutoHide,
        ] {
            assert_sidebar_mode_layout(&mut state, mode);
        }
    }

    #[test]
    fn hit_test_chrome_reports_tabs_omnibox_banner_and_pane_local_coords() {
        let mut state = ShellState::new("default", Some("https://example.com"));
        let second = 20u64;
        let right = 21u64;
        state.apply_host_tab_sync(
            &[
                (10, "Example".to_owned(), "https://example.com".to_owned()),
                (
                    second,
                    "Second".to_owned(),
                    "https://second.example.com".to_owned(),
                ),
                (
                    right,
                    "Right".to_owned(),
                    "https://right.example.com".to_owned(),
                ),
            ],
            Some(second),
        );
        if let Some(ws) = state.active_workspace_mut() {
            ws.split_layout = Some(SplitNode::Split {
                axis: SplitAxis::Horizontal,
                ratio: 0.5,
                first: Box::new(SplitNode::Leaf { tab_id: second }),
                second: Box::new(SplitNode::Leaf { tab_id: right }),
            });
            if let Some(tab) = ws.tabs.iter_mut().find(|t| t.tab_id == second) {
                tab.agent_active = true;
            }
        }

        let layout = compute_shell_layout(&state, 1000, 600);
        let (tab_id, tab_rect) = layout.tab_rects[0];
        assert_eq!(
            hit_test_shell(&layout, tab_rect.x as f32 + 2.0, tab_rect.y as f32 + 2.0),
            ShellHitTarget::Tab(tab_id)
        );
        assert_eq!(
            hit_test_shell(
                &layout,
                layout.omnibox.x as f32 + 10.0,
                layout.omnibox.y as f32 + 10.0
            ),
            ShellHitTarget::Omnibox
        );
        let banner = layout.takeover_banner.expect("banner");
        assert_eq!(
            hit_test_shell(&layout, banner.x as f32 + 5.0, banner.y as f32 + 5.0),
            ShellHitTarget::TakeoverBanner
        );

        let (pane_id, pane_rect) = layout.panes[1];
        assert_eq!(
            hit_test_shell(
                &layout,
                pane_rect.x as f32 + 15.0,
                pane_rect.y as f32 + 25.0
            ),
            ShellHitTarget::ContentPane {
                tab_id: pane_id,
                local_x: 15.0,
                local_y: 25.0,
            }
        );
        assert_eq!(
            hit_test_shell(&layout, -5.0, 10.0),
            ShellHitTarget::ChromeBackground
        );
    }

    #[test]
    fn render_browser_frame_paints_accent_banner_web_pane_and_checks_budget() {
        let mut state = ShellState::new("default", Some("https://example.com"));
        state.apply_host_tab_sync(
            &[(10, "Example".to_owned(), "https://example.com".to_owned())],
            Some(10),
        );
        if let Some(p) = state.active_profile_mut() {
            p.meta.accent_rgb = [20, 180, 90];
        }
        if let Some(ws) = state.active_workspace_mut()
            && let Some(t) = ws.tabs.first_mut()
        {
            t.agent_active = true;
        }
        state.command_palette.open = true;
        state.find_bar.open = true;

        let pane_w = 64u32;
        let pane_h = 48u32;
        let mut pane = vec![0u8; (pane_w * pane_h * 4) as usize];
        for px in pane.as_chunks_mut::<4>().0 {
            px.copy_from_slice(&[200, 40, 220, 255]);
        }

        let (layout, rgba) =
            render_browser_frame(&state, 640, 400, Some((pane_w, pane_h, &pane))).expect("render");
        assert_eq!(layout.accent_rail.width, 0);
        let banner = layout.takeover_banner.expect("banner");
        let banner_mid = sample_pixel(
            &rgba,
            640,
            banner.x + banner.width / 2,
            banner.y + banner.height / 2,
        );
        // Inset mint-tinted agent banner differs from outer chrome shell.
        assert_ne!(banner_mid, crate::tokens::DARK_TOKENS.shell);
        // Web pane outside the command palette card remains untinted.
        assert_eq!(
            sample_pixel(&rgba, 640, layout.content.x + 20, layout.content.y + 20),
            [200, 40, 220, 255]
        );

        let err = render_browser_frame(&state, 20_000, 20_000, None);
        assert!(matches!(err, Err(ShellError::Present(_))));
    }

    fn center(r: PixelRect) -> (f32, f32) {
        (
            r.x as f32 + r.width as f32 * 0.5,
            r.y as f32 + r.height as f32 * 0.5,
        )
    }

    fn popover_row_center(
        active_id: &str,
        state: &ShellState,
        layout: &ShellLayout,
        target: &str,
    ) -> (f32, f32) {
        let spec = crate::popovers::menu_spec_for_state(active_id, state).expect("menu spec");
        let rect = active_popover_rect_for_state(active_id, state, layout).expect("popover rect");
        let header_h = if spec.title.is_empty() || spec.id == "tooltip" {
            0
        } else {
            POPOVER_HEADER_H_PX
        };
        let mut y = rect.y + POPOVER_PAD_PX + header_h;
        for row in &spec.rows {
            match row {
                crate::popovers::DynamicMenuRowKind::Action { target: t, .. } => {
                    if t == target {
                        return (
                            rect.x as f32 + rect.width as f32 * 0.5,
                            y as f32 + POPOVER_ROW_H_PX as f32 * 0.5,
                        );
                    }
                    y += POPOVER_ROW_H_PX;
                }
                crate::popovers::DynamicMenuRowKind::Separator => y += POPOVER_SEP_H_PX,
            }
        }
        panic!("target {target} not found in menu {active_id}");
    }

    #[test]
    fn toolbar_control_clicks_open_popovers_and_emit_nav_commands() {
        let mut state = ShellState::new("default", Some("https://example.com"));
        state.apply_host_tab_sync(
            &[(42, "Example".to_owned(), "https://example.com".to_owned())],
            Some(42),
        );
        let layout = compute_shell_layout(&state, 1280, 800);
        let rects = toolbar_control_rects(&layout);

        for (rect, expected_hit, expected_cmd) in [
            (
                rects.back.expect("back"),
                ShellControlHit::Back,
                axp_browser_proto::ShellControlCommand::Back { tab_id: 42 },
            ),
            (
                rects.forward.expect("forward"),
                ShellControlHit::Forward,
                axp_browser_proto::ShellControlCommand::Forward { tab_id: 42 },
            ),
            (
                rects.reload.expect("reload"),
                ShellControlHit::Reload,
                axp_browser_proto::ShellControlCommand::Reload { tab_id: 42 },
            ),
        ] {
            let (x, y) = center(rect);
            let hit = hit_test_shell_control(&layout, x, y).expect("control hit");
            assert_eq!(hit, expected_hit);
            assert_eq!(
                apply_chrome_control_click(&mut state, hit),
                ChromeControlOutcome::Command(expected_cmd)
            );
        }

        for (rect, expected_id) in [
            (rects.site_identity.expect("identity"), "identity"),
            (rects.extensions.expect("extensions"), "extensions-pop"),
            (rects.app_menu.expect("menu"), "menu"),
            (rects.space_switcher.expect("space"), "space"),
            (
                rects.sidebar_bookmarks.expect("sb bookmarks"),
                "bookmark-menu",
            ),
            (
                rects.sidebar_downloads.expect("sb downloads"),
                "downloads-pop",
            ),
        ] {
            let (x, y) = center(rect);
            let hit = hit_test_shell_control(&layout, x, y).expect("control hit");
            assert_eq!(
                apply_chrome_control_click(&mut state, hit),
                ChromeControlOutcome::Redraw
            );
            assert_eq!(state.popovers.active_id(), Some(expected_id));
        }

        // BookmarkStar saves active page and opens Edit bookmark modal dialog.
        let (bx, by) = center(rects.bookmark_star.expect("bookmark"));
        let bhit = hit_test_shell_control(&layout, bx, by).expect("bookmark hit");
        assert_eq!(bhit, ShellControlHit::BookmarkStar);
        assert_eq!(
            apply_chrome_control_click(&mut state, bhit),
            ChromeControlOutcome::Redraw
        );
        assert!(
            state
                .bookmarks
                .iter()
                .any(|b| b.url == "https://example.com")
        );
        assert_eq!(state.modal_dialog.active_id(), Some("bookmark"));
    }

    #[test]
    fn popover_item_clicks_open_submenu_dialog_or_emit_command() {
        let mut state = ShellState::new("default", Some("https://example.com"));
        state.apply_host_tab_sync(
            &[(7, "Example".to_owned(), "https://example.com".to_owned())],
            Some(7),
        );
        state.extensions.push(axp_browser_proto::ExtensionEntry {
            id: "reader-ext".to_owned(),
            name: "Reader".to_owned(),
            version: "1.0.0".to_owned(),
            enabled: true,
            permissions: Vec::new(),
        });
        let layout = compute_shell_layout(&state, 1280, 800);

        // Submenu row opens nested submenu
        state.popovers.open("menu");
        let (sx, sy) = popover_row_center("menu", &state, &layout, "history-pop");
        assert_eq!(
            apply_popover_left_click(&mut state, &layout, sx, sy),
            ChromeControlOutcome::Redraw
        );
        assert_eq!(state.popovers.active_id(), Some("history-pop"));
        assert_eq!(state.popovers.depth(), 2);

        // Action row emits ShellControlCommand::CreateTab
        state.popovers.open("menu");
        let (nx, ny) = popover_row_center("menu", &state, &layout, "new");
        assert_eq!(
            apply_popover_left_click(&mut state, &layout, nx, ny),
            ChromeControlOutcome::Command(axp_browser_proto::ShellControlCommand::CreateTab {
                url: Some("browsr://home".to_owned()),
            })
        );
        assert!(state.omnibox.focused);
        assert!(!state.popovers.is_open());

        // Real extension row in extensions-pop emits ExtensionSetEnabled
        state.popovers.open("extensions-pop");
        let (ex, ey) = popover_row_center("extensions-pop", &state, &layout, "ext-toggle:0");
        assert_eq!(
            apply_popover_left_click(&mut state, &layout, ex, ey),
            ChromeControlOutcome::Command(
                axp_browser_proto::ShellControlCommand::ExtensionSetEnabled {
                    id: "reader-ext".to_owned(),
                    enabled: false,
                }
            )
        );
        assert!(!state.popovers.is_open());

        // Dialog row opens modal dialog
        state.popovers.open("profile");
        let (dx, dy) = popover_row_center("profile", &state, &layout, "create-profile");
        assert_eq!(
            apply_popover_left_click(&mut state, &layout, dx, dy),
            ChromeControlOutcome::Redraw
        );
        assert!(!state.popovers.is_open());
        assert_eq!(state.modal_dialog.active_id(), Some("create-profile"));

        // Outside click dismisses popover
        state.popovers.open("menu");
        assert_eq!(
            apply_popover_left_click(&mut state, &layout, 10.0, 10.0),
            ChromeControlOutcome::Redraw
        );
        assert!(!state.popovers.is_open());
    }

    #[test]
    fn modal_dialog_cancel_confirm_and_outside_clicks() {
        let mut state = ShellState::new("default", Some("https://example.com"));
        let viewport = PixelRect {
            x: 0,
            y: 0,
            width: 1280,
            height: 800,
        };

        assert!(state.modal_dialog.open("create-profile"));
        let spec = crate::dialog_specs::dialog_spec("create-profile").expect("spec");
        let safety = state.modal_dialog.effective_safety(&spec);
        let dlg = crate::dialogs::compute_dialog_layout(viewport, &spec, safety);

        // Outside click swallowed, dialog stays open
        assert_eq!(
            apply_modal_dialog_left_click(&mut state, viewport, 5.0, 5.0),
            ChromeControlOutcome::None
        );
        assert!(state.modal_dialog.is_open());

        // Cancel click dismisses dialog
        let (cx, cy) = center(dlg.cancel_btn);
        assert_eq!(
            apply_modal_dialog_left_click(&mut state, viewport, cx, cy),
            ChromeControlOutcome::Redraw
        );
        assert!(!state.modal_dialog.is_open());

        // Confirm click closes dialog and creates profile + emits SwitchWorkspace
        assert!(state.modal_dialog.open("create-profile"));
        let (px, py) = center(dlg.primary_btn);
        assert!(matches!(
            apply_modal_dialog_left_click(&mut state, viewport, px, py),
            ChromeControlOutcome::Command(
                axp_browser_proto::ShellControlCommand::SwitchWorkspace { .. }
            )
        ));
        assert!(!state.modal_dialog.is_open());
    }
}
