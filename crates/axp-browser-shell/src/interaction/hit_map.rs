//! Revisioned logical-CSS hit-test cache (`FrameHitMap`) for chrome, overlays, CSD, and internal pages.

use winit::window::ResizeDirection;

use crate::internal_pages::InternalHitTarget;
use crate::model::{ShellState, SidebarMode};
use crate::shell::control_hit::{
    ModalDialogHit, POPOVER_HEADER_H_PX, POPOVER_PAD_PX, POPOVER_ROW_H_PX, POPOVER_SEP_H_PX,
    ShellControlHit, active_popover_rect_for_state, toolbar_control_rects,
};
use crate::shell::find_bar::find_bar_layout;
use crate::shell::layout::{PixelRect, ShellHitTarget, ShellLayout, devtools_header_rects};

const TAB_CLOSE_BTN_SIZE_PX: u32 = 20;
const TAB_CLOSE_RIGHT_INSET_PX: u32 = 14;

/// Interactive control kind inside an internal `browsr://` or `axp://` page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InternalHitKind {
    /// Action button or segmented option.
    Button,
    /// Boolean toggle switch.
    Toggle,
    /// Navigation link or sidebar route entry.
    Link,
    /// Quick-access or option card.
    Card,
    /// Editable text input field.
    TextInput,
}

/// Cached hit entry emitted during internal-page layout/paint using active theme tokens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InternalPageHit {
    /// Stable control identifier used for hover, press, and keyboard-focus tracking.
    pub id: String,
    /// Logical CSS bounding rectangle.
    pub rect: PixelRect,
    /// Control kind determining cursor icon and visual affordance.
    pub kind: InternalHitKind,
    /// Semantic internal-page action dispatched on activation.
    pub target: InternalHitTarget,
}

/// Unified hit target stored in [`FrameHitMap`].
#[derive(Debug, Clone, PartialEq)]
pub enum FrameHitTarget {
    /// Window resize border or corner for Wayland/CSD window management (8 directions).
    ResizeEdge(ResizeDirection),
    /// Draggable titlebar background region.
    TitlebarDrag,
    /// Painted toolbar or sidebar icon control.
    ShellControl(ShellControlHit),
    /// Independent tab close button inside an expanded tab row.
    TabClose(u64),
    /// General chrome target (`Tab`, `Omnibox`, `ProfileButton`, `ContentPane`, etc.).
    Chrome(ShellHitTarget),
    /// Find-in-page text input field.
    FindInput,
    /// Find-in-page previous match button.
    FindPrev,
    /// Find-in-page next match button.
    FindNext,
    /// Find-in-page close button.
    FindClose,
    /// DevTools header close (`×`) button.
    DevToolsClose,
    /// DevTools header dock position toggle button.
    DevToolsDockToggle,
    /// Command palette card backdrop.
    PaletteBackdrop,
    /// Command palette result row by index.
    PaletteRow(usize),
    /// Right-click context menu row by index.
    ContextMenuRow(usize),
    /// Active popover menu backdrop (header, padding, separators).
    PopoverBackdrop,
    /// Active popover menu row by index.
    PopoverRow {
        /// Row index inside the active menu spec.
        row_index: usize,
        /// Whether activating the row opens a nested submenu.
        is_submenu: bool,
    },
    /// Active modal dialog button or backdrop scrim.
    ModalDialog(ModalDialogHit),
    /// Interactive control inside an internal `browsr://` or `axp://` page.
    InternalPage(InternalPageHit),
}

/// Single hit-testable region inside [`FrameHitMap`].
#[derive(Debug, Clone, PartialEq)]
pub struct FrameHitEntry {
    /// Logical CSS bounding rectangle.
    pub rect: PixelRect,
    /// Semantic target matched by this region.
    pub target: FrameHitTarget,
    /// Whether this control is currently enabled (disabled controls keep `CursorIcon::Default`).
    pub enabled: bool,
}

/// Revisioned logical-CSS hit-test cache populated during layout/paint.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FrameHitMap {
    /// Monotonic layout revision this hit map corresponds to.
    pub layout_revision: u64,
    /// Layered hit regions ordered back-to-front (hit testing searches in reverse).
    pub entries: Vec<FrameHitEntry>,
}

impl FrameHitMap {
    /// Create an empty hit map at revision `0`.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Clear all cached entries and stamp the map with `next_revision`.
    pub fn invalidate(&mut self, next_revision: u64) {
        self.layout_revision = next_revision;
        self.entries.clear();
    }

    /// Return `true` when this hit map matches `revision` and has populated entries.
    #[must_use]
    pub fn is_valid_for(&self, revision: u64) -> bool {
        self.layout_revision == revision && !self.entries.is_empty()
    }

    /// Append a non-empty hit entry to the top of the z-order stack.
    pub fn push(&mut self, rect: PixelRect, target: FrameHitTarget, enabled: bool) {
        if rect.width > 0 && rect.height > 0 {
            self.entries.push(FrameHitEntry {
                rect,
                target,
                enabled,
            });
        }
    }

    /// Append cached internal-page hit entries emitted during layout/paint.
    pub fn push_internal_hits(&mut self, hits: Vec<InternalPageHit>) {
        for hit in hits {
            let rect = hit.rect;
            self.push(rect, FrameHitTarget::InternalPage(hit), true);
        }
    }

    /// Populate Wayland/CSD 8-direction resize edges and optional titlebar drag target.
    pub fn populate_csd_edges(
        &mut self,
        window_w: u32,
        window_h: u32,
        border_px: u32,
        titlebar_rect: Option<PixelRect>,
    ) {
        if let Some(tb) = titlebar_rect {
            self.push(tb, FrameHitTarget::TitlebarDrag, true);
        }
        let b = border_px.clamp(2, 16);
        let c = b.saturating_mul(2);
        if window_w <= c || window_h <= c {
            return;
        }
        let iw = window_w.saturating_sub(c.saturating_mul(2));
        let ih = window_h.saturating_sub(c.saturating_mul(2));
        let edges = [
            (
                PixelRect {
                    x: c,
                    y: 0,
                    width: iw,
                    height: b,
                },
                ResizeDirection::North,
            ),
            (
                PixelRect {
                    x: c,
                    y: window_h - b,
                    width: iw,
                    height: b,
                },
                ResizeDirection::South,
            ),
            (
                PixelRect {
                    x: 0,
                    y: c,
                    width: b,
                    height: ih,
                },
                ResizeDirection::West,
            ),
            (
                PixelRect {
                    x: window_w - b,
                    y: c,
                    width: b,
                    height: ih,
                },
                ResizeDirection::East,
            ),
            (
                PixelRect {
                    x: 0,
                    y: 0,
                    width: c,
                    height: c,
                },
                ResizeDirection::NorthWest,
            ),
            (
                PixelRect {
                    x: window_w - c,
                    y: 0,
                    width: c,
                    height: c,
                },
                ResizeDirection::NorthEast,
            ),
            (
                PixelRect {
                    x: 0,
                    y: window_h - c,
                    width: c,
                    height: c,
                },
                ResizeDirection::SouthWest,
            ),
            (
                PixelRect {
                    x: window_w - c,
                    y: window_h - c,
                    width: c,
                    height: c,
                },
                ResizeDirection::SouthEast,
            ),
        ];
        for (rect, dir) in edges {
            self.push(rect, FrameHitTarget::ResizeEdge(dir), true);
        }
    }

    /// Populate all chrome, toolbar, sidebar, tab, popover, context-menu, and dialog hits.
    pub fn populate_from_layout(
        &mut self,
        layout: &ShellLayout,
        state: &ShellState,
        revision: u64,
    ) {
        self.populate_from_layout_with_internal(layout, state, revision, Vec::new());
    }

    /// Populate all chrome, internal-page, and overlay hits in strict back-to-front z-order.
    ///
    /// `TitlebarDrag` is pushed FIRST (background z-order) on the top chrome bar strip so
    /// interactive toolbar controls, tabs, and `layout.omnibox` always win hit-testing.
    pub fn populate_from_layout_with_internal(
        &mut self,
        layout: &ShellLayout,
        state: &ShellState,
        revision: u64,
        internal_hits: Vec<InternalPageHit>,
    ) {
        self.invalidate(revision);
        let top_bar_h = layout.omnibox.y.saturating_add(layout.omnibox.height).max(
            layout
                .top_tab_strip
                .map_or(0, |r| r.y.saturating_add(r.height)),
        );
        if top_bar_h > 0 {
            self.push(
                PixelRect {
                    x: 0,
                    y: 0,
                    width: layout.window_w,
                    height: top_bar_h,
                },
                FrameHitTarget::TitlebarDrag,
                true,
            );
        }
        for &(tab_id, pane_rect) in &layout.panes {
            let target = ShellHitTarget::ContentPane {
                tab_id,
                local_x: 0.0,
                local_y: 0.0,
            };
            self.push(pane_rect, FrameHitTarget::Chrome(target), true);
        }
        self.push_internal_hits(internal_hits);
        self.push(
            layout.omnibox,
            FrameHitTarget::Chrome(ShellHitTarget::Omnibox),
            true,
        );
        self.push(
            layout.profile_button,
            FrameHitTarget::Chrome(ShellHitTarget::ProfileButton),
            true,
        );
        self.push(
            layout.new_tab_button,
            FrameHitTarget::Chrome(ShellHitTarget::NewTabButton),
            true,
        );
        if let Some(banner) = layout.takeover_banner {
            self.push(
                banner,
                FrameHitTarget::Chrome(ShellHitTarget::TakeoverBanner),
                true,
            );
        }
        let compact = state.sidebar_mode == SidebarMode::VerticalCompact;
        let active_tab_id = state.active_workspace().and_then(|ws| ws.active_tab_id);
        for &(tab_id, rect) in &layout.tab_rects {
            self.push(
                rect,
                FrameHitTarget::Chrome(ShellHitTarget::Tab(tab_id)),
                true,
            );
            if !compact && rect.width >= 76 && active_tab_id == Some(tab_id) {
                self.push(
                    tab_close_button_rect(rect),
                    FrameHitTarget::TabClose(tab_id),
                    true,
                );
            }
        }
        self.push_toolbar_controls(layout, state);
        self.push_devtools_hits(layout);
        self.push_overlay_hits(layout, state);
    }

    fn push_devtools_hits(&mut self, layout: &ShellLayout) {
        let Some(dock) = layout.devtools_dock else {
            return;
        };
        self.push(
            dock,
            FrameHitTarget::Chrome(ShellHitTarget::DevToolsBody),
            true,
        );
        for &(tab, rect) in &layout.devtools_tab_rects {
            self.push(
                rect,
                FrameHitTarget::Chrome(ShellHitTarget::DevToolsTab(tab)),
                true,
            );
        }
        let hdr = devtools_header_rects(dock);
        self.push(hdr.dock_toggle, FrameHitTarget::DevToolsDockToggle, true);
        self.push(hdr.close, FrameHitTarget::DevToolsClose, true);
    }

    fn push_toolbar_controls(&mut self, layout: &ShellLayout, state: &ShellState) {
        let r = toolbar_control_rects(layout);
        let has_tab = state.active_tab().is_some();
        for (rect_opt, ctrl, enabled) in [
            (r.back, ShellControlHit::Back, has_tab),
            (r.forward, ShellControlHit::Forward, has_tab),
            (r.reload, ShellControlHit::Reload, has_tab),
            (r.site_identity, ShellControlHit::SiteIdentity, true),
            (r.bookmark_star, ShellControlHit::BookmarkStar, true),
            (r.split_pane, ShellControlHit::SplitPaneToggle, has_tab),
            (r.extensions, ShellControlHit::Extensions, true),
            (r.app_menu, ShellControlHit::AppMenu, true),
            (r.sidebar_toggle, ShellControlHit::SidebarToggle, true),
            (r.space_switcher, ShellControlHit::SpaceSwitcher, true),
            (r.sidebar_overview, ShellControlHit::SidebarOverview, true),
            (r.sidebar_bookmarks, ShellControlHit::SidebarBookmarks, true),
            (r.sidebar_downloads, ShellControlHit::SidebarDownloads, true),
            (r.sidebar_settings, ShellControlHit::SidebarSettings, true),
        ] {
            if let Some(rect) = rect_opt {
                self.push(rect, FrameHitTarget::ShellControl(ctrl), enabled);
            }
        }
    }

    fn push_overlay_hits(&mut self, layout: &ShellLayout, state: &ShellState) {
        if state.find_bar.open
            && let Some(fb) = find_bar_layout(layout.content)
        {
            self.push(fb.input, FrameHitTarget::FindInput, true);
            self.push(fb.prev_btn, FrameHitTarget::FindPrev, true);
            self.push(fb.next_btn, FrameHitTarget::FindNext, true);
            self.push(fb.close_btn, FrameHitTarget::FindClose, true);
        }
        if state.command_palette.open && layout.content.is_non_empty() {
            let c = layout.content;
            let w = 520u32.min(c.width.saturating_sub(24).max(1));
            let h = 280u32.min(c.height.saturating_sub(24).max(1));
            let card = PixelRect {
                x: c.x.saturating_add((c.width.saturating_sub(w)) / 2),
                y: c.y.saturating_add(44.min(c.height.saturating_sub(h))),
                width: w,
                height: h,
            };
            self.push(card, FrameHitTarget::PaletteBackdrop, true);
            let entries = state.command_palette.matching_entries(state);
            let row_h = 30u32;
            let mut ry = card.y.saturating_add(48);
            for idx in 0..entries.len().min(7) {
                if ry.saturating_add(row_h) > card.y.saturating_add(card.height) {
                    break;
                }
                self.push(
                    PixelRect {
                        x: card.x.saturating_add(8),
                        y: ry,
                        width: card.width.saturating_sub(16),
                        height: row_h,
                    },
                    FrameHitTarget::PaletteRow(idx),
                    true,
                );
                ry = ry.saturating_add(row_h);
            }
        }
        for (profile_id, rect) in &layout.profile_switcher_rows {
            self.push(
                *rect,
                FrameHitTarget::Chrome(ShellHitTarget::ProfileSwitcherItem(profile_id.clone())),
                true,
            );
        }
        self.push_popover_and_dialog_hits(layout, state);
    }

    fn push_popover_and_dialog_hits(&mut self, layout: &ShellLayout, state: &ShellState) {
        if state.context_menu.open {
            for idx in 0..state.context_menu.items.len() {
                if let Some(rect) = state.context_menu.item_rect(idx) {
                    self.push(rect, FrameHitTarget::ContextMenuRow(idx), true);
                }
            }
        }
        if let Some(active_id) = state.popovers.active_id()
            && let Some(spec) = crate::popovers::menu_spec_for_state(active_id, state)
            && let Some(rect) = active_popover_rect_for_state(active_id, state, layout)
        {
            self.push(rect, FrameHitTarget::PopoverBackdrop, true);
            let header_h = if spec.title.is_empty() || spec.id == "tooltip" {
                0
            } else {
                POPOVER_HEADER_H_PX
            };
            let inner_x = rect.x.saturating_add(POPOVER_PAD_PX);
            let inner_w = rect.width.saturating_sub(POPOVER_PAD_PX.saturating_mul(2));
            let mut cy = rect
                .y
                .saturating_add(POPOVER_PAD_PX)
                .saturating_add(header_h);
            for (row_index, row) in spec.rows.iter().enumerate() {
                if cy >= rect.y.saturating_add(rect.height) {
                    break;
                }
                match row {
                    crate::popovers::DynamicMenuRowKind::Action { submenu, .. } => {
                        let rr = PixelRect {
                            x: inner_x,
                            y: cy,
                            width: inner_w,
                            height: POPOVER_ROW_H_PX,
                        };
                        self.push(
                            rr,
                            FrameHitTarget::PopoverRow {
                                row_index,
                                is_submenu: *submenu,
                            },
                            true,
                        );
                        cy = cy.saturating_add(POPOVER_ROW_H_PX);
                    }
                    crate::popovers::DynamicMenuRowKind::Separator => {
                        cy = cy.saturating_add(POPOVER_SEP_H_PX);
                    }
                }
            }
        }
        self.push_modal_dialog_hits(layout, state);
    }

    fn push_modal_dialog_hits(&mut self, layout: &ShellLayout, state: &ShellState) {
        if let Some(id) = state.modal_dialog.active_id()
            && let Some(base) = crate::dialog_specs::dialog_spec(id)
            && let Some(spec) = crate::dialogs::dialog_spec_for_state(id, state)
        {
            let vp = PixelRect {
                x: 0,
                y: 0,
                width: layout.window_w,
                height: layout.window_h,
            };
            let dlg = crate::dialogs::compute_dynamic_dialog_layout(
                vp,
                &spec,
                state.modal_dialog.effective_safety(&base),
            );
            self.push(
                vp,
                FrameHitTarget::ModalDialog(ModalDialogHit::Outside),
                true,
            );
            for (idx, field_rect) in crate::dialogs::compute_dialog_field_rects(&dlg, &spec.fields)
                .into_iter()
                .enumerate()
            {
                self.push(
                    field_rect,
                    FrameHitTarget::ModalDialog(ModalDialogHit::Field(idx)),
                    true,
                );
            }
            self.push(
                dlg.cancel_btn,
                FrameHitTarget::ModalDialog(ModalDialogHit::Cancel),
                true,
            );
            self.push(
                dlg.primary_btn,
                FrameHitTarget::ModalDialog(ModalDialogHit::Primary),
                true,
            );
        }
    }

    /// Hit-test a logical CSS coordinate `(x, y)` from top-most to bottom-most layer.
    #[must_use]
    pub fn hit_test(&self, x: f32, y: f32) -> Option<&FrameHitEntry> {
        self.entries.iter().rev().find(|e| e.rect.contains(x, y))
    }
}

/// Compute the logical CSS hit rect for a tab's trailing close button.
#[must_use]
pub fn tab_close_button_rect(tab_rect: PixelRect) -> PixelRect {
    let cx = tab_rect
        .x
        .saturating_add(tab_rect.width)
        .saturating_sub(TAB_CLOSE_RIGHT_INSET_PX);
    let cy = tab_rect.y.saturating_add(tab_rect.height / 2);
    let half = TAB_CLOSE_BTN_SIZE_PX / 2;
    PixelRect {
        x: cx.saturating_sub(half),
        y: cy.saturating_sub(half),
        width: TAB_CLOSE_BTN_SIZE_PX,
        height: TAB_CLOSE_BTN_SIZE_PX,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::layout::compute_shell_layout;

    #[test]
    fn omnibox_and_toolbar_controls_never_shadowed_by_titlebar_drag() {
        let state = ShellState::new("default", Some("https://example.com"));
        let layout = compute_shell_layout(&state, 1280, 800);
        let mut hit_map = FrameHitMap::new();
        hit_map.populate_from_layout(&layout, &state, 1);
        hit_map.populate_csd_edges(layout.window_w, layout.window_h, 6, None);

        let omni_cx = layout.omnibox.x as f32 + layout.omnibox.width as f32 * 0.5;
        let omni_cy = layout.omnibox.y as f32 + layout.omnibox.height as f32 * 0.5;
        let omni_hit = hit_map.hit_test(omni_cx, omni_cy).expect("omnibox hit");
        assert_eq!(
            omni_hit.target,
            FrameHitTarget::Chrome(ShellHitTarget::Omnibox),
            "clicking center of layout.omnibox must hit Omnibox, not TitlebarDrag"
        );

        let controls = toolbar_control_rects(&layout);
        if let Some(back) = controls.back {
            let bx = back.x as f32 + back.width as f32 * 0.5;
            let by = back.y as f32 + back.height as f32 * 0.5;
            let hit = hit_map.hit_test(bx, by).expect("back button hit");
            assert_eq!(
                hit.target,
                FrameHitTarget::ShellControl(ShellControlHit::Back)
            );
        }

        // Outer 6px window border remains a ResizeEdge.
        let border_hit = hit_map.hit_test(2.0, 2.0).expect("corner resize hit");
        assert_eq!(
            border_hit.target,
            FrameHitTarget::ResizeEdge(ResizeDirection::NorthWest)
        );
    }
}
