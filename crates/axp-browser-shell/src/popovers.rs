//! Popover menu positioning, declarative `map.js` specs, nested stack state, and painting.

use crate::shell::font_vector::{
    UiFont, draw_text_styled, measure_text_styled, vertical_center_text_y,
};
use crate::shell::icons::{UiIcon, draw_icon};
use crate::shell::layout::PixelRect;
use crate::shell::paint::ShellPalette;
use crate::shell::vector::{VectorPainter, clamp_scale_factor, scale_u32};
use crate::tokens::{
    DARK_TOKENS, ICON_STROKE_PX, LIGHT_TOKENS, RADIUS_CONTROL_PX, RADIUS_PANEL_PX,
};

/// Separation between an invoking control and its popover menu in logical pixels.
pub const POPOVER_GAP_PX: u32 = 6;

/// Minimum safe margin from viewport edges when clamping a popover in logical pixels.
pub const POPOVER_MARGIN_PX: u32 = 8;

/// Deliberate hover delay before opening a nested submenu in milliseconds.
pub const SUBMENU_HOVER_MS: u32 = 180;

/// Minimum popover menu width in logical pixels.
pub const POPOVER_MIN_W_PX: u32 = 265;

/// Maximum popover menu width in logical pixels.
pub const POPOVER_MAX_W_PX: u32 = 296;

const MENU_PAD_PX: u32 = 7;
const MENU_HEADER_H_PX: u32 = 34;
const MENU_HEADER_FONT_PX: f32 = 13.5;
const MENU_HEADER_PAD_X_PX: u32 = 14;
const MENU_ACTIVE_STROKE_PX: f64 = 1.5;
const MENU_ROW_H_PX: u32 = 37;
const MENU_SEP_H_PX: u32 = 9;
const MENU_FONT_PX: f32 = 13.0;
const SHORTCUT_FONT_PX: f32 = 11.5;
const MENU_ICON_SIZE: f64 = 16.0;
const MENU_CHEVRON_SIZE: f64 = 15.0;
const MENU_ICON_OFFSET_X: u32 = 18;
const MENU_LABEL_OFFSET_X: u32 = 36;
const MENU_TRAIL_PAD_X: u32 = 24;

fn is_dark_palette(palette: &ShellPalette) -> bool {
    let luma = 0.2126 * f32::from(palette.bg[0])
        + 0.7152 * f32::from(palette.bg[1])
        + 0.0722 * f32::from(palette.bg[2]);
    luma < 128.0
}

fn accent_for_palette(palette: &ShellPalette) -> [u8; 4] {
    if is_dark_palette(palette) {
        DARK_TOKENS.focus_ring
    } else {
        LIGHT_TOKENS.focus_ring
    }
}

/// Logical-pixel bounding rectangle of the control that invokes a popover menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PopoverAnchor {
    /// Left edge in logical pixels.
    pub x: u32,
    /// Top edge in logical pixels.
    pub y: u32,
    /// Width in logical pixels.
    pub w: u32,
    /// Height in logical pixels.
    pub h: u32,
}

/// Position a popover relative to `anchor` with a `6px` gap, edge flipping, and `8px` margin.
///
/// When the viewport is smaller than the requested popover plus margins, dimensions are clamped
/// to fit cleanly inside the viewport without arithmetic underflow.
#[must_use]
pub fn position_popover(
    anchor: PopoverAnchor,
    pop_w: u32,
    pop_h: u32,
    win_w: u32,
    win_h: u32,
    open_upward: bool,
) -> PixelRect {
    position_popover_aligned(anchor, pop_w, pop_h, win_w, win_h, open_upward, false)
}

/// Position a popover relative to `anchor` with optional right-edge alignment.
pub(crate) fn position_popover_aligned(
    anchor: PopoverAnchor,
    pop_w: u32,
    pop_h: u32,
    win_w: u32,
    win_h: u32,
    open_upward: bool,
    align_right: bool,
) -> PixelRect {
    let margin_x = POPOVER_MARGIN_PX.min(win_w / 2);
    let margin_y = POPOVER_MARGIN_PX.min(win_h / 2);
    let usable_w = win_w.saturating_sub(margin_x.saturating_mul(2));
    let usable_h = win_h.saturating_sub(margin_y.saturating_mul(2));
    let w = pop_w.min(usable_w);
    let h = pop_h.min(usable_h);

    let max_x = win_w.saturating_sub(margin_x).saturating_sub(w);
    let max_y = win_h.saturating_sub(margin_y).saturating_sub(h);

    let x = if align_right || anchor.x.saturating_add(w) > win_w.saturating_sub(margin_x) {
        anchor
            .x
            .saturating_add(anchor.w)
            .saturating_sub(w)
            .max(margin_x)
            .min(max_x)
    } else {
        anchor.x.max(margin_x).min(max_x)
    };

    let below_y = anchor
        .y
        .saturating_add(anchor.h)
        .saturating_add(POPOVER_GAP_PX);
    let above_y = anchor.y.checked_sub(POPOVER_GAP_PX.saturating_add(h));
    let fits_below = below_y.saturating_add(h) <= win_h.saturating_sub(margin_y);
    let fits_above = above_y.is_some_and(|ay| ay >= margin_y);

    let y = match (open_upward, fits_above, fits_below) {
        (true, true, _) | (false, true, false) => above_y.unwrap_or(margin_y),
        (false, _, true) | (true, false, true) => below_y,
        _ => below_y.max(margin_y).min(max_y),
    };

    PixelRect {
        x,
        y,
        width: w,
        height: h,
    }
}

/// Single entry inside a popover menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuRowKind {
    /// Interactive command row with optional shortcut hint and submenu chevron.
    Action {
        /// Leading icon from the Browsr `24x24` icon set.
        icon: UiIcon,
        /// Display label text.
        label: &'static str,
        /// Action or submenu target identifier matching `map.js`.
        target: &'static str,
        /// Optional keyboard shortcut hint (e.g. `"Ctrl T"`).
        shortcut: Option<&'static str>,
        /// True when activating this row opens a nested submenu.
        submenu: bool,
    },
    /// Horizontal hairline separator between row groups.
    Separator,
}

/// Declarative specification for a popover menu surface.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MenuSpec {
    /// Stable menu identifier from `map.js`.
    pub id: &'static str,
    /// Accessible menu title.
    pub title: &'static str,
    /// Ordered menu rows and separators.
    pub rows: &'static [MenuRowKind],
}

/// Single entry inside a live state-bound popover menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DynamicMenuRowKind {
    /// Interactive command row with optional shortcut hint and submenu chevron.
    Action {
        /// Leading icon from the Browsr `24x24` icon set.
        icon: UiIcon,
        /// Display label text.
        label: String,
        /// Action, dialog, URL, or submenu target identifier.
        target: String,
        /// Optional keyboard shortcut hint (e.g. `"Ctrl T"`).
        shortcut: Option<String>,
        /// True when activating this row opens a nested submenu.
        submenu: bool,
    },
    /// Horizontal hairline separator between row groups.
    Separator,
}

/// Live state-bound specification for a popover menu surface.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DynamicMenuSpec {
    /// Stable menu identifier.
    pub id: &'static str,
    /// Accessible menu title.
    pub title: String,
    /// Ordered menu rows and separators.
    pub rows: Vec<DynamicMenuRowKind>,
}

impl DynamicMenuSpec {
    /// Convert a static [`MenuSpec`] into an owned [`DynamicMenuSpec`].
    #[must_use]
    pub fn from_static(spec: MenuSpec) -> Self {
        let rows = spec
            .rows
            .iter()
            .map(|r| match *r {
                MenuRowKind::Action {
                    icon,
                    label,
                    target,
                    shortcut,
                    submenu,
                } => DynamicMenuRowKind::Action {
                    icon,
                    label: label.to_owned(),
                    target: target.to_owned(),
                    shortcut: shortcut.map(str::to_owned),
                    submenu,
                },
                MenuRowKind::Separator => DynamicMenuRowKind::Separator,
            })
            .collect();
        Self {
            id: spec.id,
            title: spec.title.to_owned(),
            rows,
        }
    }
}

pub use crate::popover_specs::{POPOVER_MENU_IDS, menu_spec, menu_spec_for_state};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PopoverLevel {
    menu_id: &'static str,
    selected_idx: usize,
}

/// Manages a primary popover menu and an optional nested submenu stack.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PopoverStack {
    levels: Vec<PopoverLevel>,
}

impl PopoverStack {
    /// Create an empty, closed popover stack.
    #[must_use]
    pub fn new() -> Self {
        Self { levels: Vec::new() }
    }

    /// Open `menu_id` as the primary menu, replacing any previously open menus.
    pub fn open(&mut self, menu_id: &'static str) {
        self.levels.clear();
        let selected_idx = first_action_index(menu_id);
        self.levels.push(PopoverLevel {
            menu_id,
            selected_idx,
        });
    }

    /// Open `menu_id` as a nested submenu above the primary menu.
    ///
    /// If no primary menu is open, opens `menu_id` as the primary menu.
    /// If a submenu is already open, replaces it while keeping the primary menu intact.
    pub fn open_submenu(&mut self, menu_id: &'static str) {
        let selected_idx = first_action_index(menu_id);
        if self.levels.is_empty() {
            self.levels.push(PopoverLevel {
                menu_id,
                selected_idx,
            });
            return;
        }
        self.levels.truncate(1);
        self.levels.push(PopoverLevel {
            menu_id,
            selected_idx,
        });
    }

    /// Close the top menu level (`ArrowLeft`); returns `true` if a level was closed.
    pub fn close_level(&mut self) -> bool {
        self.levels.pop().is_some()
    }

    /// Close every open menu surface (`Escape`).
    pub fn dismiss_all(&mut self) {
        self.levels.clear();
    }

    /// Return `true` when at least one menu surface is open.
    #[must_use]
    pub fn is_open(&self) -> bool {
        !self.levels.is_empty()
    }

    /// Return the identifier of the currently active (topmost) menu, if any.
    #[must_use]
    pub fn active_id(&self) -> Option<&'static str> {
        self.levels.last().map(|l| l.menu_id)
    }

    /// Return the selected row index on the active menu, or `0` if closed.
    #[must_use]
    pub fn selected_idx(&self) -> usize {
        self.levels.last().map_or(0, |l| l.selected_idx)
    }

    /// Update the selected row index on the active menu (for pointer hover sync).
    pub fn set_selected_idx(&mut self, idx: usize) -> bool {
        let Some(top) = self.levels.last_mut() else {
            return false;
        };
        if top.selected_idx != idx {
            top.selected_idx = idx;
            true
        } else {
            false
        }
    }

    /// Return the number of open menu levels (`0`, `1`, or `2`).
    #[must_use]
    pub fn depth(&self) -> usize {
        self.levels.len()
    }

    /// Move selection on the active menu by `delta`, skipping separators and wrapping around.
    pub fn move_selection(&mut self, delta: isize) {
        let Some(top) = self.levels.last_mut() else {
            return;
        };
        let Some(spec) = menu_spec(top.menu_id) else {
            return;
        };
        let actionable: Vec<usize> = spec
            .rows
            .iter()
            .enumerate()
            .filter_map(|(idx, row)| matches!(row, MenuRowKind::Action { .. }).then_some(idx))
            .collect();
        if actionable.is_empty() {
            return;
        }
        let pos = actionable
            .iter()
            .position(|&idx| idx == top.selected_idx)
            .unwrap_or(0) as isize;
        let len = actionable.len() as isize;
        let next = (pos + delta).rem_euclid(len) as usize;
        if let Some(&row_idx) = actionable.get(next) {
            top.selected_idx = row_idx;
        }
    }

    /// Move selection on the active live state-bound menu by `delta`, skipping separators.
    pub fn move_selection_for_state(&mut self, state: &crate::model::ShellState, delta: isize) {
        let Some(top) = self.levels.last_mut() else {
            return;
        };
        let Some(spec) = menu_spec_for_state(top.menu_id, state) else {
            return;
        };
        let actionable: Vec<usize> = spec
            .rows
            .iter()
            .enumerate()
            .filter_map(|(idx, row)| {
                matches!(row, DynamicMenuRowKind::Action { .. }).then_some(idx)
            })
            .collect();
        if actionable.is_empty() {
            return;
        }
        let pos = actionable
            .iter()
            .position(|&idx| idx == top.selected_idx)
            .unwrap_or(0) as isize;
        let len = actionable.len() as isize;
        let next = (pos + delta).rem_euclid(len) as usize;
        if let Some(&row_idx) = actionable.get(next) {
            top.selected_idx = row_idx;
        }
    }

    /// Return the target action/submenu ID of the currently selected row on the active menu.
    #[must_use]
    pub fn selected_target(&self) -> Option<&'static str> {
        let top = self.levels.last()?;
        let spec = menu_spec(top.menu_id)?;
        match spec.rows.get(top.selected_idx)? {
            MenuRowKind::Action { target, .. } => Some(target),
            MenuRowKind::Separator => None,
        }
    }

    /// Return the target action/submenu ID of the selected row on the live state-bound menu.
    #[must_use]
    pub fn selected_target_for_state(&self, state: &crate::model::ShellState) -> Option<String> {
        let top = self.levels.last()?;
        let spec = menu_spec_for_state(top.menu_id, state)?;
        match spec.rows.get(top.selected_idx)? {
            DynamicMenuRowKind::Action { target, .. } => Some(target.clone()),
            DynamicMenuRowKind::Separator => None,
        }
    }
}

fn first_action_index(menu_id: &str) -> usize {
    menu_spec(menu_id)
        .and_then(|spec| {
            spec.rows
                .iter()
                .position(|row| matches!(row, MenuRowKind::Action { .. }))
        })
        .unwrap_or(0)
}

fn dynamic_menu_header_height(spec: &DynamicMenuSpec) -> u32 {
    if spec.title.is_empty() || spec.id == "tooltip" {
        0
    } else {
        MENU_HEADER_H_PX
    }
}

/// Compute logical `(width, height)` for a live [`DynamicMenuSpec`].
pub(crate) fn measure_dynamic_menu(spec: &DynamicMenuSpec) -> (u32, u32) {
    let mut h = MENU_PAD_PX
        .saturating_mul(2)
        .saturating_add(dynamic_menu_header_height(spec));
    for row in &spec.rows {
        h = h.saturating_add(match row {
            DynamicMenuRowKind::Action { .. } => MENU_ROW_H_PX,
            DynamicMenuRowKind::Separator => MENU_SEP_H_PX,
        });
    }
    (POPOVER_MIN_W_PX, h)
}

/// Paint a live [`DynamicMenuSpec`] popover card into an RGBA8 buffer at HiDPI `scale`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_dynamic_popover_menu(
    buf: &mut [u8],
    phys_w: u32,
    phys_h: u32,
    rect: PixelRect,
    scale: f32,
    spec: &DynamicMenuSpec,
    selected_idx: usize,
    palette: &ShellPalette,
) {
    if rect.width == 0 || rect.height == 0 || phys_w == 0 || phys_h == 0 {
        return;
    }
    let s = clamp_scale_factor(scale);
    let dark = is_dark_palette(palette);
    let accent = accent_for_palette(palette);
    let shadow_intensity = if dark { 2.4 } else { 1.0 };
    let mut painter = VectorPainter::new(phys_w, phys_h);
    painter.set_scale(s);

    painter.draw_shadow_stack(rect, f64::from(RADIUS_PANEL_PX), shadow_intensity);
    painter.fill_rounded_rect(rect, f64::from(RADIUS_PANEL_PX), palette.panel);
    painter.stroke_rounded_rect(rect, f64::from(RADIUS_PANEL_PX), 1.0, palette.divider);

    let inner_x = rect.x.saturating_add(MENU_PAD_PX);
    let inner_w = rect.width.saturating_sub(MENU_PAD_PX.saturating_mul(2));
    let mut cursor_y = rect
        .y
        .saturating_add(MENU_PAD_PX)
        .saturating_add(dynamic_menu_header_height(spec));

    for (idx, row) in spec.rows.iter().enumerate() {
        if cursor_y >= rect.y.saturating_add(rect.height) {
            break;
        }
        match row {
            DynamicMenuRowKind::Separator => {
                let sep_y = cursor_y.saturating_add(MENU_SEP_H_PX / 2);
                let sep_color = if dark {
                    [0x44, 0x56, 0x67, 0xff]
                } else {
                    palette.divider
                };
                painter.fill_rect_alpha(
                    PixelRect {
                        x: inner_x.saturating_add(6),
                        y: sep_y,
                        width: inner_w.saturating_sub(12),
                        height: 1,
                    },
                    sep_color,
                );
                cursor_y = cursor_y.saturating_add(MENU_SEP_H_PX);
            }
            DynamicMenuRowKind::Action { icon, submenu, .. } => {
                let row_rect = PixelRect {
                    x: inner_x,
                    y: cursor_y,
                    width: inner_w,
                    height: MENU_ROW_H_PX,
                };
                paint_popover_action_row(
                    &mut painter,
                    row_rect,
                    *icon,
                    *submenu,
                    idx == selected_idx,
                    matches!(spec.id, "profile" | "space"),
                    dark,
                    palette,
                    accent,
                );
                cursor_y = cursor_y.saturating_add(MENU_ROW_H_PX);
            }
        }
    }
    painter.render_into_rgba(buf, phys_w, phys_h);
    draw_dynamic_popover_labels(
        buf,
        phys_w,
        phys_h,
        rect,
        s,
        spec,
        selected_idx,
        palette,
        accent,
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_dynamic_popover_labels(
    buf: &mut [u8],
    phys_w: u32,
    phys_h: u32,
    rect: PixelRect,
    s: f32,
    spec: &DynamicMenuSpec,
    selected_idx: usize,
    palette: &ShellPalette,
    accent: [u8; 4],
) {
    let inner_x = rect.x.saturating_add(MENU_PAD_PX);
    let inner_w = rect.width.saturating_sub(MENU_PAD_PX.saturating_mul(2));
    let header_h = dynamic_menu_header_height(spec);
    let mut cursor_y = rect.y.saturating_add(MENU_PAD_PX);
    if header_h > 0 {
        let header_y = vertical_center_text_y(
            scale_u32(cursor_y, s),
            scale_u32(header_h, s),
            MENU_HEADER_FONT_PX * s,
            UiFont::Bold,
        );
        draw_text_styled(
            buf,
            phys_w,
            phys_h,
            scale_u32(rect.x.saturating_add(MENU_HEADER_PAD_X_PX), s),
            header_y,
            scale_u32(rect.width.saturating_sub(MENU_HEADER_PAD_X_PX * 2), s),
            MENU_HEADER_FONT_PX * s,
            UiFont::Bold,
            palette.text,
            &spec.title,
        );
        cursor_y = cursor_y.saturating_add(header_h);
    }
    let is_switcher = matches!(spec.id, "profile" | "space");
    for (idx, row) in spec.rows.iter().enumerate() {
        if cursor_y >= rect.y.saturating_add(rect.height) {
            break;
        }
        match row {
            DynamicMenuRowKind::Separator => cursor_y = cursor_y.saturating_add(MENU_SEP_H_PX),
            DynamicMenuRowKind::Action {
                label,
                shortcut,
                submenu,
                ..
            } => {
                let text_color = if is_switcher && idx == selected_idx {
                    accent
                } else {
                    palette.text
                };
                let row_y_phys = scale_u32(cursor_y, s);
                let row_h_phys = scale_u32(MENU_ROW_H_PX, s);
                let sc_w_opt = shortcut
                    .as_deref()
                    .map(|sc| measure_text_styled(SHORTCUT_FONT_PX, UiFont::Mono, sc));
                let trail_reserve = if *submenu { MENU_TRAIL_PAD_X } else { 12 }
                    .saturating_add(sc_w_opt.map_or(0, |w| w.saturating_add(16)));
                draw_text_styled(
                    buf,
                    phys_w,
                    phys_h,
                    scale_u32(inner_x.saturating_add(MENU_LABEL_OFFSET_X), s),
                    vertical_center_text_y(
                        row_y_phys,
                        row_h_phys,
                        MENU_FONT_PX * s,
                        UiFont::Regular,
                    ),
                    scale_u32(
                        inner_w
                            .saturating_sub(MENU_LABEL_OFFSET_X)
                            .saturating_sub(trail_reserve),
                        s,
                    ),
                    MENU_FONT_PX * s,
                    UiFont::Regular,
                    text_color,
                    label,
                );
                if let (Some(sc), Some(sc_w)) = (shortcut.as_deref(), sc_w_opt) {
                    let sc_x = inner_x
                        .saturating_add(inner_w)
                        .saturating_sub(12)
                        .saturating_sub(sc_w);
                    let sc_y = vertical_center_text_y(
                        row_y_phys,
                        row_h_phys,
                        SHORTCUT_FONT_PX * s,
                        UiFont::Mono,
                    );
                    draw_text_styled(
                        buf,
                        phys_w,
                        phys_h,
                        scale_u32(sc_x, s),
                        sc_y,
                        scale_u32(sc_w.saturating_add(4), s),
                        SHORTCUT_FONT_PX * s,
                        UiFont::Mono,
                        palette.text_muted,
                        sc,
                    );
                }
                cursor_y = cursor_y.saturating_add(MENU_ROW_H_PX);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_popover_action_row(
    painter: &mut VectorPainter,
    row_rect: PixelRect,
    icon: UiIcon,
    submenu: bool,
    is_active: bool,
    is_switcher: bool,
    dark: bool,
    palette: &ShellPalette,
    accent: [u8; 4],
) {
    let tint = if dark {
        DARK_TOKENS.tint
    } else {
        LIGHT_TOKENS.tint
    };
    let fg = if is_active {
        let active_fill = if is_switcher { tint } else { palette.panel };
        painter.fill_rounded_rect(row_rect, f64::from(RADIUS_CONTROL_PX), active_fill);
        painter.stroke_rounded_rect(
            row_rect,
            f64::from(RADIUS_CONTROL_PX),
            MENU_ACTIVE_STROKE_PX,
            accent,
        );
        if is_switcher { accent } else { palette.text }
    } else {
        palette.text_muted
    };
    let icon_col = if is_active && is_switcher {
        accent
    } else {
        palette.text_muted
    };
    let cy = f64::from(row_rect.y) + f64::from(row_rect.height) * 0.5;
    draw_icon(
        painter,
        icon,
        f64::from(row_rect.x.saturating_add(MENU_ICON_OFFSET_X)),
        cy,
        MENU_ICON_SIZE,
        f64::from(ICON_STROKE_PX),
        icon_col,
    );
    if submenu {
        draw_icon(
            painter,
            UiIcon::ChevronRight,
            f64::from(row_rect.x.saturating_add(row_rect.width).saturating_sub(14)),
            cy,
            MENU_CHEVRON_SIZE,
            f64::from(ICON_STROKE_PX),
            fg,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn position_popover_enforces_gap_below_and_margin() {
        let anchor = PopoverAnchor {
            x: 100,
            y: 40,
            w: 32,
            h: 28,
        };
        let rect = position_popover(anchor, 265, 180, 1280, 800, false);
        assert_eq!(rect.x, 100);
        assert_eq!(rect.y, 40 + 28 + POPOVER_GAP_PX);
        assert_eq!(rect.width, 265);
        assert_eq!(rect.height, 180);
    }

    #[test]
    fn position_popover_flips_above_at_bottom_edge() {
        let anchor = PopoverAnchor {
            x: 120,
            y: 740,
            w: 32,
            h: 28,
        };
        let rect = position_popover(anchor, 265, 180, 1280, 800, false);
        assert_eq!(rect.y, 740 - POPOVER_GAP_PX - 180);
        assert!(rect.y >= POPOVER_MARGIN_PX);
    }

    #[test]
    fn position_popover_flips_left_at_right_edge() {
        let anchor = PopoverAnchor {
            x: 1220,
            y: 40,
            w: 36,
            h: 28,
        };
        let rect = position_popover(anchor, 265, 180, 1280, 800, false);
        assert_eq!(rect.x + rect.width, 1220 + 36);
        assert!(rect.x + rect.width <= 1280 - POPOVER_MARGIN_PX);
    }

    #[test]
    fn position_popover_clamps_on_small_viewport() {
        let anchor = PopoverAnchor {
            x: 20,
            y: 20,
            w: 24,
            h: 24,
        };
        let rect = position_popover(anchor, 296, 320, 200, 150, false);
        assert_eq!(rect.x, POPOVER_MARGIN_PX);
        assert_eq!(rect.y, POPOVER_MARGIN_PX);
        assert_eq!(rect.width, 200 - POPOVER_MARGIN_PX * 2);
        assert_eq!(rect.height, 150 - POPOVER_MARGIN_PX * 2);
    }

    #[test]
    fn position_popover_upward_falls_back_below_near_top() {
        let anchor = PopoverAnchor {
            x: 100,
            y: 20,
            w: 32,
            h: 24,
        };
        let rect = position_popover(anchor, 265, 180, 1280, 800, true);
        assert_eq!(rect.y, 20 + 24 + POPOVER_GAP_PX);
    }

    #[test]
    fn popover_stack_nested_close_level_vs_dismiss_all() {
        let mut stack = PopoverStack::new();
        assert!(!stack.is_open());
        assert_eq!(stack.active_id(), None);

        stack.open("menu");
        assert!(stack.is_open());
        assert_eq!(stack.depth(), 1);
        assert_eq!(stack.active_id(), Some("menu"));
        assert_eq!(stack.selected_target(), Some("new"));

        stack.open_submenu("submenu");
        assert_eq!(stack.depth(), 2);
        assert_eq!(stack.active_id(), Some("submenu"));
        assert_eq!(stack.selected_target(), Some("network"));

        // ArrowLeft closes one level back to primary menu.
        assert!(stack.close_level());
        assert!(stack.is_open());
        assert_eq!(stack.depth(), 1);
        assert_eq!(stack.active_id(), Some("menu"));

        // Re-open submenu and Escape dismisses all levels.
        stack.open_submenu("zoom");
        assert_eq!(stack.depth(), 2);
        stack.dismiss_all();
        assert!(!stack.is_open());
        assert_eq!(stack.depth(), 0);
        assert_eq!(stack.active_id(), None);
        assert_eq!(stack.selected_target(), None);
        assert!(!stack.close_level());
    }

    #[test]
    fn popover_stack_move_selection_skips_separators_and_wraps() {
        let mut stack = PopoverStack::new();
        stack.open("menu");
        // First 3 rows are actions: new (0), home (1), private (2), then SEP (3), then history-pop (4).
        assert_eq!(stack.selected_target(), Some("new"));
        stack.move_selection(3);
        assert_eq!(stack.selected_target(), Some("history-pop"));
        stack.move_selection(-1);
        assert_eq!(stack.selected_target(), Some("private"));
        // Wrapping backward from index 0 hits last action ("about").
        stack.open("menu");
        stack.move_selection(-1);
        assert_eq!(stack.selected_target(), Some("about"));
    }

    #[test]
    fn all_popover_menu_ids_resolve_to_specs() {
        assert_eq!(POPOVER_MENU_IDS.len(), 30);
        for &id in POPOVER_MENU_IDS {
            let spec = menu_spec(id);
            assert!(spec.is_some(), "missing menu_spec for id `{id}`");
            let spec = spec.unwrap();
            assert_eq!(spec.id, id);
            assert!(!spec.title.is_empty(), "empty title for id `{id}`");
            assert!(!spec.rows.is_empty(), "empty rows for id `{id}`");
        }
        assert!(menu_spec("nonexistent-menu").is_none());
    }

    #[test]
    fn paint_popover_menu_renders_nonzero_pixels() {
        let spec = menu_spec("menu").expect("menu spec exists");
        let w = 320u32;
        let h = 420u32;
        let mut buf = vec![0u8; (w * h * 4) as usize];
        let rect = PixelRect {
            x: 16,
            y: 16,
            width: POPOVER_MIN_W_PX,
            height: 360,
        };
        let bg = [0xf7, 0xf9, 0xfa, 0xff];
        let fg = [0x14, 0x1a, 0x20, 0xff];
        let palette = ShellPalette {
            bg,
            sidebar_bg: bg,
            sidebar_top: bg,
            omnibox_bg: bg,
            panel: bg,
            input_bg: bg,
            input_border: fg,
            raised: bg,
            tint: bg,
            on_accent: bg,
            info: fg,
            tab_active_bg: bg,
            hover_bg: bg,
            press_bg: bg,
            divider: fg,
            border_hairline: fg,
            text: fg,
            text_muted: fg,
            tls_ok: fg,
            tls_warn: fg,
            banner_bg: bg,
            banner_text: fg,
            content_bg: bg,
            overlay_bg: bg,
            overlay_border: fg,
        };
        let dyn_spec = DynamicMenuSpec::from_static(spec);
        paint_dynamic_popover_menu(&mut buf, w, h, rect, 1.0, &dyn_spec, 0, &palette);
        assert!(buf.iter().any(|&b| b != 0));
    }

    #[test]
    fn dynamic_popovers_contain_zero_dummy_strings_for_fresh_state() {
        let state = crate::model::ShellState::new("default", Some("https://example.org/docs"));
        let forbidden = [
            "Tracker guard",
            "Key ring",
            "AXP exporter",
            "Alpine sunrise",
            "lake.example",
            "Trail guide.pdf",
            "Survey.zip",
            "alex@example.test",
            "studio@example.test",
            "North shore trail",
            "47 MB (Sleeping)",
        ];
        for id in [
            "extensions-pop",
            "bookmark-menu",
            "downloads-pop",
            "identity",
            "autofill",
            "history-pop",
            "profile",
            "space",
            "tab-hover",
        ] {
            let spec = menu_spec_for_state(id, &state).expect("dynamic spec");
            for bad in forbidden {
                assert!(
                    !spec.title.contains(bad),
                    "popover `{id}` title leaked dummy string `{bad}`: {}",
                    spec.title
                );
                for row in &spec.rows {
                    if let DynamicMenuRowKind::Action { label, .. } = row {
                        assert!(
                            !label.contains(bad),
                            "popover `{id}` row leaked dummy string `{bad}`: {label}"
                        );
                    }
                }
            }
        }
        let ext_spec = menu_spec_for_state("extensions-pop", &state).expect("ext spec");
        assert!(ext_spec.rows.iter().any(|r| matches!(
            r,
            DynamicMenuRowKind::Action { label, .. } if label == "No extensions installed"
        )));
        assert!(ext_spec.rows.iter().any(|r| matches!(
            r,
            DynamicMenuRowKind::Action { label, .. } if label == "Manage extensions"
        )));
    }
}
