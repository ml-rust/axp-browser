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

/// Compute non-overlapping chrome and pane rectangles for the given shell state and window size.
#[must_use]
pub fn compute_shell_layout(state: &ShellState, width: u32, height: u32) -> ShellLayout {
    let input = layout_input_from_shell(state);
    let mut layout = axp_browser_ui::compute_chrome_layout(&input, width, height);
    let pane_bounds = if let Some(dock) = layout.devtools_dock {
        PixelRect {
            x: layout.content.x,
            y: layout.content.y,
            width: layout.content.width,
            height: layout.content.height.saturating_sub(dock.height),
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
    layout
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
        assert_eq!(
            sample_pixel(&rgba, 640, layout.content.x + 20, layout.content.y + 20),
            [200, 40, 220, 255]
        );

        let err = render_browser_frame(&state, 20_000, 20_000, None);
        assert!(matches!(err, Err(ShellError::Present(_))));
    }
}
