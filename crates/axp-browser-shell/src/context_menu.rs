//! Right-click context menu state, hit-testing, action dispatch, and vector rendering.

use crate::model::{ShellState, ThemeMode};
use crate::shell::font_vector::{UiFont, draw_text_styled, vertical_center_text_y};
use crate::shell::layout::PixelRect;
use crate::shell::vector::{VectorPainter, clamp_scale_factor, scale_u32};
use crate::tokens::{POPOVER_RADIUS_PX, tokens_for_theme};

const MENU_WIDTH_PX: u32 = 224;
const MENU_ITEM_H_PX: u32 = 32;
const MENU_SEP_H_PX: u32 = 9;
const MENU_PAD_Y_PX: u32 = 6;
const MENU_RADIUS_PX: f64 = 12.0_f64.min(POPOVER_RADIUS_PX as f64);

/// Action entry displayed inside the right-click context menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContextMenuAction {
    /// Navigate back in the active tab history.
    Back,
    /// Navigate forward in the active tab history.
    Forward,
    /// Reload the active tab.
    Reload,
    /// Open the targeted hyperlink in a new tab.
    OpenLinkInNewTab(String),
    /// Copy the targeted hyperlink URL to the clipboard.
    CopyLink(String),
    /// Open the DevTools drawer on the active page.
    InspectElement,
    /// Open the active page source in a new tab.
    ViewSource,
    /// Trigger saving the active page to disk.
    SavePage,
    /// Undo the last edit in the focused omnibox.
    OmniboxUndo,
    /// Cut the active omnibox selection to the clipboard.
    OmniboxCut,
    /// Copy the active omnibox selection (or full URL) to the clipboard.
    OmniboxCopy,
    /// Paste clipboard text into the focused omnibox.
    OmniboxPaste,
    /// Paste clipboard text into the omnibox and immediately navigate.
    OmniboxPasteAndGo,
    /// Delete the active omnibox selection.
    OmniboxDelete,
    /// Select all text in the focused omnibox.
    OmniboxSelectAll,
}

impl ContextMenuAction {
    /// Return the human-readable menu label for this action.
    #[must_use]
    pub fn label(&self) -> &'static str {
        match self {
            Self::Back => "Back",
            Self::Forward => "Forward",
            Self::Reload => "Reload",
            Self::OpenLinkInNewTab(_) => "Open link in new tab",
            Self::CopyLink(_) => "Copy link address",
            Self::InspectElement => "Inspect element",
            Self::ViewSource => "View page source",
            Self::SavePage => "Save page as...",
            Self::OmniboxUndo => "Undo",
            Self::OmniboxCut => "Cut",
            Self::OmniboxCopy => "Copy",
            Self::OmniboxPaste => "Paste",
            Self::OmniboxPasteAndGo => "Paste and go",
            Self::OmniboxDelete => "Delete",
            Self::OmniboxSelectAll => "Select all",
        }
    }
}

/// Interactive state for the right-click context menu overlay.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ContextMenuState {
    /// Whether the menu is currently visible.
    pub open: bool,
    /// Anchor X coordinate in CSS pixels.
    pub x: f32,
    /// Anchor Y coordinate in CSS pixels.
    pub y: f32,
    /// Optional hyperlink URL under the cursor when the menu opened.
    pub link_url: Option<String>,
    /// Ordered menu items shown while open.
    pub items: Vec<ContextMenuAction>,
    /// Optional hovered row index.
    pub hovered_index: Option<usize>,
    /// Optional pressed row index.
    pub pressed_index: Option<usize>,
    /// Optional viewport `(width, height)` in CSS pixels used to clamp menu bounds.
    pub viewport: Option<(u32, u32)>,
}

impl ContextMenuState {
    /// Open the context menu at `(x, y)` for an optional `link_url`.
    pub fn open_at(&mut self, x: f32, y: f32, link_url: Option<String>) {
        let mut items = Vec::with_capacity(8);
        items.push(ContextMenuAction::Back);
        items.push(ContextMenuAction::Forward);
        items.push(ContextMenuAction::Reload);
        let safe_link = link_url.filter(|url| is_safe_link_url(url));
        if let Some(ref url) = safe_link {
            let trimmed = url.trim().to_owned();
            items.push(ContextMenuAction::OpenLinkInNewTab(trimmed.clone()));
            items.push(ContextMenuAction::CopyLink(trimmed));
        }
        items.push(ContextMenuAction::InspectElement);
        items.push(ContextMenuAction::ViewSource);
        items.push(ContextMenuAction::SavePage);

        self.open = true;
        self.x = if x.is_finite() { x.max(0.0) } else { 0.0 };
        self.y = if y.is_finite() { y.max(0.0) } else { 0.0 };
        self.link_url = safe_link.map(|url| url.trim().to_owned());
        self.items = items;
        self.hovered_index = None;
        self.pressed_index = None;
    }

    /// Open the omnibox editing context menu at `(x, y)`.
    pub fn open_omnibox_at(&mut self, x: f32, y: f32) {
        self.open = true;
        self.x = if x.is_finite() { x.max(0.0) } else { 0.0 };
        self.y = if y.is_finite() { y.max(0.0) } else { 0.0 };
        self.link_url = None;
        self.items = vec![
            ContextMenuAction::OmniboxUndo,
            ContextMenuAction::OmniboxCut,
            ContextMenuAction::OmniboxCopy,
            ContextMenuAction::OmniboxPaste,
            ContextMenuAction::OmniboxPasteAndGo,
            ContextMenuAction::OmniboxDelete,
            ContextMenuAction::OmniboxSelectAll,
        ];
        self.hovered_index = None;
        self.pressed_index = None;
    }

    /// Close the context menu and clear transient state.
    pub fn close(&mut self) {
        self.open = false;
        self.link_url = None;
        self.items.clear();
        self.hovered_index = None;
        self.pressed_index = None;
    }

    /// Update `hovered_index` on pointer movement. Returns `true` when hover changed.
    pub fn update_hover(&mut self, x: f32, y: f32) -> bool {
        let next = self.hit_test_index(x, y);
        if self.hovered_index != next {
            self.hovered_index = next;
            true
        } else {
            false
        }
    }

    /// Update `pressed_index` on pointer press/release. Returns `true` when pressed row changed.
    pub fn update_press(&mut self, x: f32, y: f32, pressed: bool) -> bool {
        let next = if pressed {
            self.hit_test_index(x, y)
        } else {
            None
        };
        if self.pressed_index != next {
            self.pressed_index = next;
            true
        } else {
            false
        }
    }

    /// Return `true` when a horizontal section divider precedes item `index`.
    #[must_use]
    pub fn has_divider_before(&self, index: usize) -> bool {
        if index == 0 {
            return false;
        }
        matches!(
            self.items.get(index),
            Some(ContextMenuAction::InspectElement | ContextMenuAction::OpenLinkInNewTab(_))
        )
    }

    fn dividers_before(&self, index: usize) -> u32 {
        (0..index.min(self.items.len()))
            .filter(|&i| self.has_divider_before(i))
            .count() as u32
    }

    /// Return the logical Y coordinate of the 1px divider line before `index`, if any.
    #[must_use]
    pub fn divider_y(&self, index: usize) -> Option<u32> {
        if !self.has_divider_before(index) {
            return None;
        }
        let item = self.item_rect(index)?;
        Some(item.y.saturating_sub(MENU_SEP_H_PX / 2 + 1))
    }

    /// Return the outer bounding rectangle of the open context menu.
    #[must_use]
    pub fn menu_rect(&self) -> Option<PixelRect> {
        if !self.open || self.items.is_empty() {
            return None;
        }
        let item_count = u32::try_from(self.items.len()).unwrap_or(0);
        let sep_count = self.dividers_before(self.items.len());
        let height = MENU_PAD_Y_PX
            .saturating_mul(2)
            .saturating_add(item_count.saturating_mul(MENU_ITEM_H_PX))
            .saturating_add(sep_count.saturating_mul(MENU_SEP_H_PX));
        let raw = PixelRect {
            x: self.x.round() as u32,
            y: self.y.round() as u32,
            width: MENU_WIDTH_PX,
            height,
        };
        if let Some((cw, ch)) = self.viewport
            && cw > 0
            && ch > 0
        {
            Some(clamp_menu_rect(raw, cw, ch))
        } else {
            Some(raw)
        }
    }

    /// Return the bounding rectangle for item row `index`.
    #[must_use]
    pub fn item_rect(&self, index: usize) -> Option<PixelRect> {
        let menu = self.menu_rect()?;
        if index >= self.items.len() {
            return None;
        }
        let row = u32::try_from(index).unwrap_or(0);
        let sep_before = self.dividers_before(index.saturating_add(1));
        Some(PixelRect {
            x: menu.x.saturating_add(4),
            y: menu
                .y
                .saturating_add(MENU_PAD_Y_PX)
                .saturating_add(row.saturating_mul(MENU_ITEM_H_PX))
                .saturating_add(sep_before.saturating_mul(MENU_SEP_H_PX)),
            width: menu.width.saturating_sub(8),
            height: MENU_ITEM_H_PX,
        })
    }

    /// Hit-test `(x, y)` against the open menu and return the matching action index.
    #[must_use]
    pub fn hit_test_index(&self, x: f32, y: f32) -> Option<usize> {
        if !self.open {
            return None;
        }
        for idx in 0..self.items.len() {
            if let Some(rect) = self.item_rect(idx)
                && rect.contains(x, y)
            {
                return Some(idx);
            }
        }
        None
    }

    /// Hit-test `(x, y)` against the open menu and return the matching [`ContextMenuAction`].
    #[must_use]
    pub fn hit_test(&self, x: f32, y: f32) -> Option<ContextMenuAction> {
        let idx = self.hit_test_index(x, y)?;
        self.items.get(idx).cloned()
    }

    /// Apply `action` to `state` and close the menu.
    ///
    /// Returns a clipboard URL payload when `action` is [`ContextMenuAction::CopyLink`].
    pub fn apply_action(state: &mut ShellState, action: ContextMenuAction) -> Option<String> {
        state.context_menu.close();
        match action {
            ContextMenuAction::OpenLinkInNewTab(url) => {
                if is_safe_link_url(&url) {
                    let trimmed = url.trim();
                    state.open_tab(trimmed, trimmed);
                }
                None
            }
            ContextMenuAction::CopyLink(url) => Some(url),
            ContextMenuAction::InspectElement => {
                state.devtools.open = true;
                state
                    .devtools
                    .set_active_tab(crate::devtools::DevToolsTab::Dom);
                None
            }
            ContextMenuAction::ViewSource => {
                if let Some(url) = state.active_tab().map(|t| t.url.clone()) {
                    let src_url = if url
                        .get(..12)
                        .is_some_and(|p| p.eq_ignore_ascii_case("view-source:"))
                    {
                        url
                    } else {
                        format!("view-source:{url}")
                    };
                    state.open_tab("Page Source", &src_url);
                }
                None
            }
            ContextMenuAction::Back
            | ContextMenuAction::Forward
            | ContextMenuAction::Reload
            | ContextMenuAction::SavePage
            | ContextMenuAction::OmniboxUndo
            | ContextMenuAction::OmniboxCut
            | ContextMenuAction::OmniboxCopy
            | ContextMenuAction::OmniboxPaste
            | ContextMenuAction::OmniboxPasteAndGo
            | ContextMenuAction::OmniboxDelete
            | ContextMenuAction::OmniboxSelectAll => None,
        }
    }
}

/// Render the open context menu at `1.0x` scale using Browsr Light/Dark design tokens.
pub fn draw_context_menu(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    menu: &ContextMenuState,
    theme: ThemeMode,
    accent: [u8; 4],
) {
    draw_context_menu_scaled(buf, cw, ch, menu, theme, accent, 1.0);
}

/// Render the open context menu scaled for HiDPI displays using Browsr Light/Dark design tokens.
pub fn draw_context_menu_scaled(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    menu: &ContextMenuState,
    theme: ThemeMode,
    accent: [u8; 4],
    scale: f32,
) {
    let Some(raw_rect) = menu.menu_rect() else {
        return;
    };
    if cw == 0 || ch == 0 {
        return;
    }
    let s = clamp_scale_factor(scale);
    let logical_w = (cw as f32 / s).round().max(1.0) as u32;
    let logical_h = (ch as f32 / s).round().max(1.0) as u32;
    let rect = clamp_menu_rect(raw_rect, logical_w, logical_h);
    let tokens = tokens_for_theme(theme);
    let panel_bg = [tokens.panel[0], tokens.panel[1], tokens.panel[2], 248];

    let mut painter = VectorPainter::new(cw, ch);
    painter.set_scale(s);
    painter.draw_shadow_stack(rect, MENU_RADIUS_PX, 1.0);
    painter.fill_rounded_rect(rect, MENU_RADIUS_PX, panel_bg);
    painter.stroke_rounded_rect(rect, MENU_RADIUS_PX, 1.0, tokens.separator);

    for (idx, _item) in menu.items.iter().enumerate() {
        let Some(row_rect) = menu.item_rect(idx) else {
            continue;
        };
        if let Some(div_y) = menu.divider_y(idx) {
            painter.fill_rounded_rect(
                PixelRect {
                    x: rect.x.saturating_add(10),
                    y: div_y,
                    width: rect.width.saturating_sub(20),
                    height: 1,
                },
                0.0,
                tokens.separator,
            );
        }
        if menu.pressed_index == Some(idx) {
            painter.fill_rounded_rect(row_rect, 8.0, tokens.tint);
            painter.stroke_rounded_rect(row_rect, 8.0, 1.5, accent);
        } else if menu.hovered_index == Some(idx) {
            painter.fill_rounded_rect(row_rect, 8.0, tokens.hover);
            painter.stroke_rounded_rect(row_rect, 8.0, 1.0, accent);
        }
    }
    painter.render_into_rgba(buf, cw, ch);

    for (idx, item) in menu.items.iter().enumerate() {
        let Some(row_rect) = menu.item_rect(idx) else {
            continue;
        };
        let ty = vertical_center_text_y(
            scale_u32(row_rect.y, s),
            scale_u32(row_rect.height, s),
            13.0 * s,
            UiFont::Regular,
        );
        let max_w = row_rect.width.saturating_sub(20);
        draw_text_styled(
            buf,
            cw,
            ch,
            scale_u32(row_rect.x.saturating_add(10), s),
            ty,
            scale_u32(max_w, s),
            13.0 * s,
            UiFont::Regular,
            tokens.ink,
            item.label(),
        );
    }
}

fn is_safe_link_url(url: &str) -> bool {
    let trimmed = url.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.starts_with("axp://")
        || lower.starts_with("browsr://")
}

fn clamp_menu_rect(rect: PixelRect, cw: u32, ch: u32) -> PixelRect {
    let width = rect.width.min(cw);
    let height = rect.height.min(ch);
    let x = rect.x.min(cw.saturating_sub(width));
    let y = rect.y.min(ch.saturating_sub(height));
    PixelRect {
        x,
        y,
        width,
        height,
    }
}
