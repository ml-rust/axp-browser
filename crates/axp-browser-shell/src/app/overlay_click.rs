//! Overlay, Find-bar, Command Palette, DevTools header, and tab-close left-click dispatch.

use axp_browser_proto::ShellControlCommand;

use crate::app_windows::DirtyFlags;
use crate::interaction::{FrameHitMap, FrameHitTarget};
use crate::model::ShellState;
use crate::shell::layout::{
    ChromeControlOutcome, PixelRect, ShellLayout, apply_modal_dialog_left_click,
    apply_popover_left_click,
};

/// Dispatch a left-click against modal dialogs, popovers, Find bar, Command Palette,
/// DevTools header buttons, or tab close buttons.
pub(super) fn dispatch_overlay_or_tab_close_left_click(
    state: &mut ShellState,
    layout: Option<&ShellLayout>,
    hit_map: &FrameHitMap,
    cx: f32,
    cy: f32,
) -> Option<(ChromeControlOutcome, DirtyFlags)> {
    let overlay_flags = DirtyFlags::CHROME
        .union(DirtyFlags::OVERLAY)
        .union(DirtyFlags::A11Y);
    if state.modal_dialog.is_open()
        && let Some(layout) = layout
    {
        let viewport = PixelRect {
            x: 0,
            y: 0,
            width: layout.window_w,
            height: layout.window_h,
        };
        return Some((
            apply_modal_dialog_left_click(state, viewport, cx, cy),
            overlay_flags,
        ));
    }
    if state.popovers.is_open()
        && let Some(layout) = layout
    {
        return Some((
            apply_popover_left_click(state, layout, cx, cy),
            overlay_flags,
        ));
    }
    if let Some(entry) = hit_map.hit_test(cx, cy)
        && let Some(res) = dispatch_hit_target_left_click(state, &entry.target, overlay_flags)
    {
        return Some(res);
    }
    if state.command_palette.open {
        state.command_palette.open = false;
        state.command_palette.selected_index = 0;
        return Some((ChromeControlOutcome::Redraw, overlay_flags));
    }
    None
}

fn dispatch_hit_target_left_click(
    state: &mut ShellState,
    target: &FrameHitTarget,
    overlay_flags: DirtyFlags,
) -> Option<(ChromeControlOutcome, DirtyFlags)> {
    match *target {
        FrameHitTarget::FindPrev => {
            state.find_prev();
            Some((ChromeControlOutcome::Redraw, overlay_flags))
        }
        FrameHitTarget::FindNext => {
            state.find_next();
            Some((ChromeControlOutcome::Redraw, overlay_flags))
        }
        FrameHitTarget::FindClose => {
            state.close_find_bar();
            Some((ChromeControlOutcome::Redraw, overlay_flags))
        }
        FrameHitTarget::FindInput => {
            state.omnibox.focused = false;
            state.home_search.focused = false;
            Some((ChromeControlOutcome::Redraw, overlay_flags))
        }
        FrameHitTarget::PaletteRow(idx) => {
            state.command_palette.selected_index = idx;
            let _ = crate::palette::execute_selected_palette_entry(state);
            Some((ChromeControlOutcome::Redraw, overlay_flags))
        }
        FrameHitTarget::PaletteBackdrop => Some((ChromeControlOutcome::Redraw, overlay_flags)),
        FrameHitTarget::DevToolsElementPicker => {
            state
                .devtools
                .set_active_tab(crate::devtools::DevToolsTab::Dom);
            Some((ChromeControlOutcome::Redraw, overlay_flags))
        }
        FrameHitTarget::DevToolsDeviceEmulation => {
            state.devtools.device_emulation = !state.devtools.device_emulation;
            Some((ChromeControlOutcome::Redraw, overlay_flags))
        }
        FrameHitTarget::DevToolsSettings => Some((
            ChromeControlOutcome::Command(ShellControlCommand::CreateTab {
                url: Some("browsr://settings?section=developer".to_owned()),
            }),
            overlay_flags,
        )),
        FrameHitTarget::DevToolsClose => {
            state.devtools.open = false;
            Some((
                ChromeControlOutcome::Command(ShellControlCommand::SetDevToolsOpen { open: false }),
                overlay_flags,
            ))
        }
        FrameHitTarget::DevToolsDockToggle => {
            state.devtools.dock = match state.devtools.dock {
                crate::devtools_suite::DevToolsDock::Bottom => {
                    crate::devtools_suite::DevToolsDock::Right
                }
                crate::devtools_suite::DevToolsDock::Right => {
                    crate::devtools_suite::DevToolsDock::Detached
                }
                crate::devtools_suite::DevToolsDock::Detached => {
                    crate::devtools_suite::DevToolsDock::Bottom
                }
            };
            Some((ChromeControlOutcome::Redraw, overlay_flags))
        }
        FrameHitTarget::TabClose(tab_id) => Some((
            ChromeControlOutcome::Command(ShellControlCommand::CloseTab { tab_id }),
            DirtyFlags::CHROME.union(DirtyFlags::A11Y),
        )),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::devtools_suite::DevToolsDock;
    use crate::shell::control_hit::{
        POPOVER_HEADER_H_PX, POPOVER_PAD_PX, POPOVER_ROW_H_PX, POPOVER_SEP_H_PX,
        active_popover_rect_for_state, apply_chrome_control_click, apply_modal_dialog_confirm,
        hit_test_shell_control, toolbar_control_rects,
    };
    use crate::shell::layout::{
        command_palette_rects, compute_shell_layout, devtools_header_rects,
    };

    fn center(r: PixelRect) -> (f32, f32) {
        (
            r.x as f32 + r.width as f32 * 0.5,
            r.y as f32 + r.height as f32 * 0.5,
        )
    }

    #[test]
    fn browser_menu_every_row_dispatches_non_noop_action() {
        let mut state = ShellState::new("default", Some("https://example.com"));
        state.apply_host_tab_sync(
            &[(1, "Example".to_owned(), "https://example.com".to_owned())],
            Some(1),
        );
        let layout = compute_shell_layout(&state, 1280, 800);
        let spec = crate::popovers::menu_spec_for_state("menu", &state).expect("menu spec");
        let rect = active_popover_rect_for_state("menu", &state, &layout).expect("menu rect");

        let mut row_centers = Vec::new();
        let mut y = rect.y + POPOVER_PAD_PX + POPOVER_HEADER_H_PX;
        for row in &spec.rows {
            match row {
                crate::popovers::DynamicMenuRowKind::Action { target, .. } => {
                    row_centers.push((
                        target.clone(),
                        rect.x as f32 + rect.width as f32 * 0.5,
                        y as f32 + POPOVER_ROW_H_PX as f32 * 0.5,
                    ));
                    y += POPOVER_ROW_H_PX;
                }
                crate::popovers::DynamicMenuRowKind::Separator => y += POPOVER_SEP_H_PX,
            }
        }
        assert!(row_centers.len() >= 13, "expected all Browser menu rows");

        for (target, cx, cy) in row_centers {
            let mut s = state.clone();
            s.popovers.open("menu");
            let mut hm = FrameHitMap::new();
            hm.populate_from_layout(&layout, &s, 1);
            let (outcome, _) =
                dispatch_overlay_or_tab_close_left_click(&mut s, Some(&layout), &hm, cx, cy)
                    .unwrap_or_else(|| panic!("menu row `{target}` must be handled"));
            assert_ne!(
                outcome,
                ChromeControlOutcome::None,
                "menu row `{target}` must not be a no-op"
            );
            match target.as_str() {
                "new" => {
                    assert!(matches!(
                        outcome,
                        ChromeControlOutcome::Command(ShellControlCommand::CreateTab { .. })
                    ));
                    assert!(s.omnibox.focused);
                }
                "new-window" => assert_eq!(outcome, ChromeControlOutcome::NewWindow),
                "private" => assert_eq!(outcome, ChromeControlOutcome::PrivateWindow),
                "history-pop" | "bookmark-menu" | "extensions-pop" | "zoom" | "submenu" => {
                    assert_eq!(s.popovers.active_id(), Some(target.as_str()));
                }
                "find" => {
                    assert!(s.find_bar.open);
                    assert!(!s.popovers.is_open());
                }
                "print" => assert_eq!(s.modal_dialog.active_id(), Some("print")),
                "downloads" | "general" | "about" => {
                    assert!(!s.popovers.is_open());
                    assert!(
                        !s.drain_control_commands().is_empty(),
                        "route `{target}` must emit host control command"
                    );
                }
                _ => {}
            }
        }
    }

    #[test]
    fn toolbar_sidebar_devtools_and_find_bar_buttons_all_dispatch() {
        let mut state = ShellState::new("default", Some("https://example.com"));
        state.apply_host_tab_sync(
            &[(7, "Example".to_owned(), "https://example.com".to_owned())],
            Some(7),
        );
        state.devtools.open = true;
        state.devtools.dock = DevToolsDock::Bottom;
        state.find_bar.open = true;
        state.find_bar.match_count = 3;
        state.find_bar.active_match = 0;

        let layout = compute_shell_layout(&state, 1280, 800);
        let mut hm = FrameHitMap::new();
        hm.populate_from_layout(&layout, &state, 1);

        // Every toolbar & sidebar button hits and returns non-None.
        let r = toolbar_control_rects(&layout);
        for (name, rect_opt) in [
            ("back", r.back),
            ("forward", r.forward),
            ("reload", r.reload),
            ("site_identity", r.site_identity),
            ("bookmark_star", r.bookmark_star),
            ("split_pane", r.split_pane),
            ("extensions", r.extensions),
            ("app_menu", r.app_menu),
            ("sidebar_toggle", r.sidebar_toggle),
            ("space_switcher", r.space_switcher),
            ("sidebar_overview", r.sidebar_overview),
            ("sidebar_bookmarks", r.sidebar_bookmarks),
            ("sidebar_downloads", r.sidebar_downloads),
            ("sidebar_settings", r.sidebar_settings),
        ] {
            let rect = rect_opt.unwrap_or_else(|| panic!("missing toolbar/sidebar rect `{name}`"));
            let (cx, cy) = center(rect);
            let ctrl = hit_test_shell_control(&layout, cx, cy)
                .unwrap_or_else(|| panic!("missing hit for `{name}`"));
            let mut s = state.clone();
            let outcome = apply_chrome_control_click(&mut s, ctrl);
            assert_ne!(outcome, ChromeControlOutcome::None, "`{name}` was a no-op");
        }

        // Find-bar Prev, Next, Close buttons all dispatch.
        let fb = crate::shell::find_bar::find_bar_layout(layout.content).expect("find bar");
        let (nx, ny) = center(fb.next_btn);
        assert!(
            dispatch_overlay_or_tab_close_left_click(&mut state, Some(&layout), &hm, nx, ny)
                .is_some()
        );
        assert_eq!(state.find_bar.active_match, 1);

        let (px, py) = center(fb.prev_btn);
        assert!(
            dispatch_overlay_or_tab_close_left_click(&mut state, Some(&layout), &hm, px, py)
                .is_some()
        );
        assert_eq!(state.find_bar.active_match, 0);

        let (clx, cly) = center(fb.close_btn);
        assert!(
            dispatch_overlay_or_tab_close_left_click(&mut state, Some(&layout), &hm, clx, cly)
                .is_some()
        );
        assert!(!state.find_bar.open);

        // DevTools header DockToggle and Close buttons both dispatch.
        let dock = layout.devtools_dock.expect("devtools dock");
        let hdr = devtools_header_rects(dock);
        let (dx, dy) = center(hdr.dock_toggle);
        assert!(
            dispatch_overlay_or_tab_close_left_click(&mut state, Some(&layout), &hm, dx, dy)
                .is_some()
        );
        assert_eq!(state.devtools.dock, DevToolsDock::Right);

        let (cx, cy) = center(hdr.close);
        let (close_outcome, _) =
            dispatch_overlay_or_tab_close_left_click(&mut state, Some(&layout), &hm, cx, cy)
                .expect("devtools close");
        assert_eq!(
            close_outcome,
            ChromeControlOutcome::Command(ShellControlCommand::SetDevToolsOpen { open: false })
        );
        assert!(!state.devtools.open);
    }

    #[test]
    fn modal_confirms_wire_bookmarks_profiles_spaces_clear_and_save() {
        let mut state = ShellState::new("default", Some("https://example.com"));
        state.apply_host_tab_sync(
            &[(1, "Example".to_owned(), "https://example.com".to_owned())],
            Some(1),
        );

        // Bookmark confirm emits bookmark.add SettingsUpdate.
        let mut dlg = std::mem::take(&mut state.modal_dialog);
        assert!(dlg.open_for_state("bookmark", &state));
        state.modal_dialog = dlg;
        let bm_out = apply_modal_dialog_confirm(&mut state);
        assert!(matches!(
            bm_out,
            ChromeControlOutcome::Command(ShellControlCommand::SettingsUpdate { ref key, .. })
                if key == "bookmark.add"
        ));

        // Create profile adds a profile and emits SwitchWorkspace.
        let before_profiles = state.profiles.len();
        assert!(state.modal_dialog.open("create-profile"));
        let cp_out = apply_modal_dialog_confirm(&mut state);
        assert!(matches!(
            cp_out,
            ChromeControlOutcome::Command(ShellControlCommand::SwitchWorkspace { .. })
        ));
        assert_eq!(state.profiles.len(), before_profiles + 1);

        // Delete profile removes it and switches back.
        assert!(state.modal_dialog.open("delete-profile"));
        let dp_out = apply_modal_dialog_confirm(&mut state);
        assert!(matches!(
            dp_out,
            ChromeControlOutcome::Command(ShellControlCommand::SwitchWorkspace { .. })
        ));
        assert_eq!(state.profiles.len(), before_profiles);

        // Create space adds a workspace and emits SwitchWorkspace.
        let before_spaces = state.active_profile().expect("p").workspaces.len();
        assert!(state.modal_dialog.open("create-space"));
        let cs_out = apply_modal_dialog_confirm(&mut state);
        assert!(matches!(
            cs_out,
            ChromeControlOutcome::Command(ShellControlCommand::SwitchWorkspace { .. })
        ));
        assert_eq!(
            state.active_profile().expect("p").workspaces.len(),
            before_spaces + 1
        );

        // Clear browsing data emits ClearDownloads.
        assert!(state.modal_dialog.open("clear"));
        let clr_out = apply_modal_dialog_confirm(&mut state);
        assert_eq!(
            clr_out,
            ChromeControlOutcome::Command(ShellControlCommand::ClearDownloads)
        );

        // Save / Print emit SavePage.
        assert!(state.modal_dialog.open("save"));
        assert_eq!(
            apply_modal_dialog_confirm(&mut state),
            ChromeControlOutcome::SavePage
        );
        assert!(state.modal_dialog.open("print"));
        assert_eq!(
            apply_modal_dialog_confirm(&mut state),
            ChromeControlOutcome::SavePage
        );
    }

    #[test]
    fn command_palette_hit_map_matches_shared_rects_and_dispatches_rows() {
        let mut state = ShellState::new("default", Some("https://example.com"));
        state.apply_host_tab_sync(
            &[(1, "Example".to_owned(), "https://example.com".to_owned())],
            Some(1),
        );
        state.command_palette.open = true;
        let layout = compute_shell_layout(&state, 1280, 800);
        let entries = state.command_palette.matching_entries(&state);
        let rects = command_palette_rects(layout.content, entries.len());
        assert!(!rects.rows.is_empty());
        assert!(rects.rows.len() <= crate::shell::layout::COMMAND_PALETTE_MAX_ROWS);

        let mut hm = FrameHitMap::new();
        hm.populate_from_layout(&layout, &state, 1);
        let hit_card = hm
            .entries
            .iter()
            .find(|e| e.target == FrameHitTarget::PaletteBackdrop)
            .expect("palette backdrop hit");
        assert_eq!(hit_card.rect, rects.card);

        for (idx, &row_rect) in rects.rows.iter().enumerate() {
            let (rx, ry) = center(row_rect);
            let matched = hm.hit_test(rx, ry).expect("row hit");
            assert_eq!(matched.target, FrameHitTarget::PaletteRow(idx));
            assert_eq!(matched.rect, row_rect);
        }

        let (r0x, r0y) = center(rects.rows[0]);
        let res =
            dispatch_overlay_or_tab_close_left_click(&mut state, Some(&layout), &hm, r0x, r0y);
        assert!(res.is_some());
    }

    #[test]
    fn devtools_header_crosshair_smartphone_and_settings_dispatch() {
        let mut state = ShellState::new("default", Some("https://example.com"));
        state.apply_host_tab_sync(
            &[(7, "Example".to_owned(), "https://example.com".to_owned())],
            Some(7),
        );
        state.devtools.open = true;
        state.devtools.active_tab = crate::devtools::DevToolsTab::Network;
        let layout = compute_shell_layout(&state, 1280, 800);
        let dock = layout.devtools_dock.expect("devtools dock");
        let hdr = devtools_header_rects(dock);

        let mut hm = FrameHitMap::new();
        hm.populate_from_layout(&layout, &state, 1);

        let (px, py) = center(hdr.element_picker);
        assert!(
            dispatch_overlay_or_tab_close_left_click(&mut state, Some(&layout), &hm, px, py)
                .is_some()
        );
        assert_eq!(state.devtools.active_tab, crate::devtools::DevToolsTab::Dom);

        let (ex, ey) = center(hdr.device_emulation);
        assert!(
            dispatch_overlay_or_tab_close_left_click(&mut state, Some(&layout), &hm, ex, ey)
                .is_some()
        );
        assert!(state.devtools.device_emulation);

        let (sx, sy) = center(hdr.settings);
        let (settings_out, _) =
            dispatch_overlay_or_tab_close_left_click(&mut state, Some(&layout), &hm, sx, sy)
                .expect("devtools settings click");
        assert_eq!(
            settings_out,
            ChromeControlOutcome::Command(ShellControlCommand::CreateTab {
                url: Some("browsr://settings?section=developer".to_owned()),
            })
        );
    }
}
