//! Modal dialog state machine, focus-trap navigation, safe `Enter` handling, and painting.

use crate::chrome::PixelRect;
use crate::chrome_font::GLYPH_ADVANCE;
use crate::chrome_font_vector::{
    ChromeFont, draw_text_styled, measure_text_styled, vertical_center_text_y,
};
use crate::chrome_icons::{ChromeIcon, draw_icon};
use crate::chrome_paint::ChromePalette;
use crate::chrome_vector::{VectorPainter, clamp_scale_factor, scale_u32};
pub use crate::dialog_specs::{
    DIALOG_IDS, DialogFieldKind, DialogFieldSpec, DialogSafety, DialogSpec, dialog_spec,
};
use crate::tokens::{DARK_TOKENS, ICON_STROKE_PX, LIGHT_TOKENS, RADIUS_CONTROL_PX, ThemeTokens};

const DIALOG_WIDTH_PX: u32 = 440;
const DIALOG_MARGIN_PX: u32 = 16;
const DIALOG_PAD_PX: u32 = 28;
const DIALOG_CARD_RADIUS_PX: f64 = 18.0;
const TITLE_FONT_PX: f32 = 22.0;
const BODY_FONT_PX: f32 = 14.0;
const FIELD_LABEL_FONT_PX: f32 = 12.5;
const TOGGLE_LABEL_FONT_PX: f32 = 14.0;
const FIELD_VALUE_FONT_PX: f32 = 13.5;
const BUTTON_FONT_PX: f32 = 14.0;
const TITLE_LINE_H_PX: u32 = 28;
const BODY_LINE_H_PX: u32 = 22;
const BODY_GAP_PX: u32 = 8;
const SECTION_GAP_PX: u32 = 14;
const FIELD_LABEL_H_PX: u32 = 18;
const FIELD_INPUT_H_PX: u32 = 42;
const TOGGLE_ROW_H_PX: u32 = 34;
const FIELD_ROW_GAP_PX: u32 = 8;
const CHECKBOX_SIZE_PX: u32 = 16;
const CHECKBOX_RADIUS_PX: f64 = 4.0;
const CHECKBOX_LABEL_GAP_PX: u32 = 12;
const CHECKBOX_ICON_SIZE: f64 = 11.0;
const TOP_ICON_Y_PX: u32 = 26;
const LEADING_ICON_SIZE: f64 = 24.0;
const LEADING_ICON_GAP_PX: u32 = 14;
const SELECT_CHEVRON_SIZE: f64 = 14.0;
const BUTTON_H_PX: u32 = 40;
const BUTTON_GAP_PX: u32 = 10;
const BUTTON_PAD_X_PX: u32 = 18;
const CANCEL_LABEL: &str = "Cancel";
const FOCUS_STROKE_PX: f64 = 2.0;
const DARK_INPUT_BG: [u8; 4] = [0x12, 0x18, 0x20, 0xff];
const CHECK_ACCENT_LIGHT: [u8; 4] = [0x0a, 0x7d, 0x66, 0xff];
const CHECK_ACCENT_DARK: [u8; 4] = [0x4e, 0xf7, 0xcf, 0xff];
const DANGER_FILL_LIGHT: [u8; 4] = [0xb9, 0x1c, 0x48, 0xff];
const DANGER_FILL_DARK: [u8; 4] = [0xf8, 0x71, 0x71, 0xff];
const DANGER_INK_LIGHT: [u8; 4] = [0xff, 0xff, 0xff, 0xff];
const DANGER_INK_DARK: [u8; 4] = [0x1a, 0x06, 0x0a, 0xff];

/// Outcome produced when a user confirms or cancels a modal dialog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DialogOutcome {
    /// The dialog was explicitly confirmed and closed.
    Confirmed {
        /// Identifier of the confirmed dialog.
        id: String,
        /// Target route or action token from [`DialogSpec::target_route`].
        target_route: String,
    },
    /// The dialog was cancelled via Escape, Cancel button, or backdrop dismissal.
    Cancelled,
}

/// Interactive state for the single active modal dialog surface.
///
/// Focus slot order is `[0..field_count]` for fields, `field_count` for Cancel,
/// and `field_count + 1` for Primary.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ModalDialogState {
    active_id: Option<String>,
    focused_index: usize,
    safety_override: Option<DialogSafety>,
}

impl ModalDialogState {
    /// Create a closed modal dialog state.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            active_id: None,
            focused_index: 0,
            safety_override: None,
        }
    }

    /// Open a dialog by `id`, returning `true` if the identifier resolves to a known spec.
    ///
    /// `Normal` dialogs focus slot `0` (first field, or Primary if there are no fields).
    /// `Destructive`, `Financial`, and `AgentApproval` dialogs always focus the Cancel button.
    pub fn open(&mut self, id: &str) -> bool {
        let Some(spec) = dialog_spec(id) else {
            return false;
        };
        let field_count = spec.fields.len();
        self.focused_index = initial_focus_slot(spec.safety, field_count);
        self.active_id = Some(id.to_owned());
        self.safety_override = None;
        true
    }

    /// Close the active dialog and reset focus.
    pub fn close(&mut self) {
        self.active_id = None;
        self.focused_index = 0;
        self.safety_override = None;
    }

    /// Return `true` when a modal dialog is currently open.
    #[must_use]
    pub fn is_open(&self) -> bool {
        self.active_id.is_some()
    }

    /// Return the identifier of the active modal dialog, if any.
    #[must_use]
    pub fn active_id(&self) -> Option<&str> {
        self.active_id.as_deref()
    }

    /// Return the currently focused slot index inside the active dialog.
    #[must_use]
    pub fn focused_index(&self) -> usize {
        self.focused_index
    }

    /// Advance focus to the next slot (`Tab`), wrapping within `0..total_slots`.
    pub fn focus_next(&mut self) {
        let total = self.total_slots();
        if total == 0 {
            return;
        }
        self.focused_index = (self.focused_index + 1) % total;
    }

    /// Move focus to the previous slot (`Shift+Tab`), wrapping within `0..total_slots`.
    pub fn focus_prev(&mut self) {
        let total = self.total_slots();
        if total == 0 {
            return;
        }
        self.focused_index = if self.focused_index == 0 {
            total - 1
        } else {
            self.focused_index - 1
        };
    }

    /// Cancel and close the active dialog (`Escape`).
    pub fn handle_escape(&mut self) -> DialogOutcome {
        self.close();
        DialogOutcome::Cancelled
    }

    /// Handle `Enter` on the active dialog.
    ///
    /// For non-`Normal` safety levels (`Destructive`, `Financial`, `AgentApproval`),
    /// returns `None` unless focus is explicitly on the Primary button (`field_count + 1`).
    pub fn handle_enter(&mut self) -> Option<DialogOutcome> {
        let spec = dialog_spec(self.active_id.as_deref()?)?;
        let safety = self.safety_override.unwrap_or(spec.safety);
        let cancel_idx = spec.fields.len();
        let primary_idx = cancel_idx + 1;

        if safety != DialogSafety::Normal && self.focused_index != primary_idx {
            return None;
        }
        if self.focused_index == cancel_idx {
            self.close();
            return Some(DialogOutcome::Cancelled);
        }
        let id = self.active_id.take()?;
        self.focused_index = 0;
        self.safety_override = None;
        Some(DialogOutcome::Confirmed {
            id,
            target_route: spec.target_route.to_owned(),
        })
    }

    fn total_slots(&self) -> usize {
        self.active_id
            .as_deref()
            .and_then(dialog_spec)
            .map_or(0, |spec| spec.fields.len() + 2)
    }

    #[cfg(test)]
    fn set_safety_override(&mut self, safety: DialogSafety) {
        self.safety_override = Some(safety);
        if let Some(spec) = self.active_id.as_deref().and_then(dialog_spec) {
            self.focused_index = initial_focus_slot(safety, spec.fields.len());
        }
    }
}

const fn initial_focus_slot(safety: DialogSafety, field_count: usize) -> usize {
    match safety {
        DialogSafety::Normal => {
            if field_count > 0 {
                0
            } else {
                field_count + 1
            }
        }
        DialogSafety::Destructive | DialogSafety::Financial | DialogSafety::AgentApproval => {
            field_count
        }
    }
}

fn is_dark_palette(palette: &ChromePalette) -> bool {
    u32::from(palette.bg[0]) + u32::from(palette.bg[1]) + u32::from(palette.bg[2]) < 384
}

fn resolve_tokens(palette: &ChromePalette) -> &'static ThemeTokens {
    if is_dark_palette(palette) {
        &DARK_TOKENS
    } else {
        &LIGHT_TOKENS
    }
}

fn wrap_lines(text: &str, max_chars: usize) -> Vec<String> {
    let limit = max_chars.max(8);
    let mut lines = Vec::new();
    let mut current = String::new();
    for word in text.split_whitespace() {
        let word_len = word.chars().count();
        if current.is_empty() {
            current.push_str(word);
        } else if current.chars().count() + 1 + word_len <= limit {
            current.push(' ');
            current.push_str(word);
        } else {
            lines.push(current);
            current = word.to_owned();
        }
    }
    if !current.is_empty() {
        lines.push(current);
    }
    lines
}

fn field_row_height(kind: DialogFieldKind) -> u32 {
    if kind == DialogFieldKind::Toggle {
        TOGGLE_ROW_H_PX
    } else {
        FIELD_LABEL_H_PX.saturating_add(FIELD_INPUT_H_PX)
    }
}

fn measure_card_height(body_line_count: usize, fields: &[DialogFieldSpec], has_icon: bool) -> u32 {
    let top_h = if has_icon {
        TOP_ICON_Y_PX + LEADING_ICON_SIZE as u32 + LEADING_ICON_GAP_PX
    } else {
        DIALOG_PAD_PX
    };
    let mut h = top_h.saturating_add(DIALOG_PAD_PX);
    h = h.saturating_add(TITLE_LINE_H_PX);
    if body_line_count > 0 {
        h = h
            .saturating_add(BODY_GAP_PX)
            .saturating_add((body_line_count as u32).saturating_mul(BODY_LINE_H_PX));
    }
    if !fields.is_empty() {
        h = h.saturating_add(SECTION_GAP_PX);
        for (idx, field) in fields.iter().enumerate() {
            if idx > 0 {
                h = h.saturating_add(FIELD_ROW_GAP_PX);
            }
            h = h.saturating_add(field_row_height(field.kind));
        }
    }
    h.saturating_add(SECTION_GAP_PX + 6)
        .saturating_add(BUTTON_H_PX)
}

fn button_width(label: &str) -> u32 {
    let text_w = measure_text_styled(BUTTON_FONT_PX, ChromeFont::SemiBold, label);
    text_w
        .saturating_add(BUTTON_PAD_X_PX.saturating_mul(2))
        .max(84)
}

struct DialogLayout {
    card: PixelRect,
    inner_x: u32,
    inner_w: u32,
    title_y: u32,
    body_y: u32,
    fields_y: u32,
    cancel_btn: PixelRect,
    primary_btn: PixelRect,
    body_lines: Vec<String>,
}

fn compute_dialog_layout(
    viewport: PixelRect,
    spec: &DialogSpec,
    safety: DialogSafety,
) -> DialogLayout {
    let has_icon = safety == DialogSafety::Destructive;
    let max_w = viewport
        .width
        .saturating_sub(DIALOG_MARGIN_PX.saturating_mul(2));
    let card_w = DIALOG_WIDTH_PX.min(max_w.max(1));
    let inner_w = card_w.saturating_sub(DIALOG_PAD_PX.saturating_mul(2));
    let approx_char_w = (GLYPH_ADVANCE.max(1) as f32 * (BODY_FONT_PX / 11.0)).round() as u32;
    let max_chars = (inner_w / approx_char_w.max(1)) as usize;
    let body_lines = wrap_lines(spec.body, max_chars);
    let card_h = measure_card_height(body_lines.len(), spec.fields, has_icon).min(
        viewport
            .height
            .saturating_sub(DIALOG_MARGIN_PX.saturating_mul(2))
            .max(1),
    );

    let card_x = viewport
        .x
        .saturating_add(viewport.width.saturating_sub(card_w) / 2);
    let card_y = viewport
        .y
        .saturating_add(viewport.height.saturating_sub(card_h) / 2);
    let card = PixelRect {
        x: card_x,
        y: card_y,
        width: card_w,
        height: card_h,
    };

    let inner_x = card.x.saturating_add(DIALOG_PAD_PX);
    let title_y = card.y.saturating_add(if has_icon {
        TOP_ICON_Y_PX + LEADING_ICON_SIZE as u32 + LEADING_ICON_GAP_PX
    } else {
        DIALOG_PAD_PX
    });
    let body_y = title_y
        .saturating_add(TITLE_LINE_H_PX)
        .saturating_add(BODY_GAP_PX);
    let body_h = (body_lines.len() as u32).saturating_mul(BODY_LINE_H_PX);
    let fields_y = body_y.saturating_add(body_h).saturating_add(SECTION_GAP_PX);

    let btn_y = card
        .y
        .saturating_add(card.height)
        .saturating_sub(DIALOG_PAD_PX)
        .saturating_sub(BUTTON_H_PX);
    let primary_w = button_width(spec.primary_label).min(inner_w / 2 + 24);
    let cancel_w =
        button_width(CANCEL_LABEL).min(inner_w.saturating_sub(primary_w + BUTTON_GAP_PX));
    let primary_x = inner_x.saturating_add(inner_w).saturating_sub(primary_w);
    let cancel_x = primary_x
        .saturating_sub(BUTTON_GAP_PX)
        .saturating_sub(cancel_w);

    DialogLayout {
        card,
        inner_x,
        inner_w,
        title_y,
        body_y,
        fields_y,
        cancel_btn: PixelRect {
            x: cancel_x,
            y: btn_y,
            width: cancel_w,
            height: BUTTON_H_PX,
        },
        primary_btn: PixelRect {
            x: primary_x,
            y: btn_y,
            width: primary_w,
            height: BUTTON_H_PX,
        },
        body_lines,
    }
}

/// Paint the active modal dialog over `viewport` with a translucent scrim, centered card,
/// form fields, Cancel button, and Primary action button.
pub(crate) fn paint_modal_dialog(
    buf: &mut [u8],
    phys_w: u32,
    phys_h: u32,
    viewport: PixelRect,
    scale: f32,
    state: &ModalDialogState,
    palette: &ChromePalette,
) {
    if !state.is_open() || viewport.width == 0 || viewport.height == 0 || phys_w == 0 || phys_h == 0
    {
        return;
    }
    let Some(id) = state.active_id() else {
        return;
    };
    let Some(spec) = dialog_spec(id) else {
        return;
    };
    let safety = state.safety_override.unwrap_or(spec.safety);
    let dark = is_dark_palette(palette);
    let tokens = resolve_tokens(palette);
    let layout = compute_dialog_layout(viewport, &spec, safety);
    let s = clamp_scale_factor(scale);

    crate::chrome_vector::blur_rgba_backdrop(
        buf,
        phys_w,
        phys_h,
        (5.0 * s).round().max(1.0) as u32,
    );

    let mut painter = VectorPainter::new(phys_w, phys_h);
    painter.set_scale(s);

    // Strong translucent backdrop scrim blocking parent interaction visually.
    painter.draw_backdrop_veil_rect(viewport, tokens.scrim);

    // Centered 440px panel card with airy shadow stack and crisp 1px border.
    let shadow_intensity = if dark { 2.4 } else { 1.0 };
    painter.draw_shadow_stack(layout.card, DIALOG_CARD_RADIUS_PX, shadow_intensity);
    painter.fill_rounded_rect(layout.card, DIALOG_CARD_RADIUS_PX, palette.panel);
    painter.stroke_rounded_rect(layout.card, DIALOG_CARD_RADIUS_PX, 1.0, palette.divider);

    if safety == DialogSafety::Destructive {
        let icon_cx = f64::from(layout.inner_x) + LEADING_ICON_SIZE * 0.5;
        let icon_cy =
            f64::from(layout.card.y.saturating_add(TOP_ICON_Y_PX)) + LEADING_ICON_SIZE * 0.5;
        draw_icon(
            &mut painter,
            ChromeIcon::AlertTriangle,
            icon_cx,
            icon_cy,
            LEADING_ICON_SIZE,
            f64::from(ICON_STROKE_PX),
            tokens.focus_ring,
        );
    }

    paint_field_boxes(
        &mut painter,
        &layout,
        spec.fields,
        state.focused_index,
        dark,
        palette,
        tokens,
    );
    paint_buttons(
        &mut painter,
        &layout,
        spec.fields.len(),
        state.focused_index,
        safety,
        dark,
        palette,
        tokens,
    );
    painter.render_into_rgba(buf, phys_w, phys_h);

    let mut pb = PaintBuf {
        buf,
        phys_w,
        phys_h,
        s,
    };
    paint_dialog_text(&mut pb, &layout, &spec, safety, dark, palette, tokens);
}

#[allow(clippy::too_many_arguments)]
fn paint_field_boxes(
    painter: &mut VectorPainter,
    layout: &DialogLayout,
    fields: &[DialogFieldSpec],
    focused_index: usize,
    dark: bool,
    palette: &ChromePalette,
    tokens: &ThemeTokens,
) {
    let input_bg = if dark {
        DARK_INPUT_BG
    } else {
        palette.omnibox_bg
    };
    let check_accent = if dark {
        CHECK_ACCENT_DARK
    } else {
        CHECK_ACCENT_LIGHT
    };
    let mut y = layout.fields_y;
    for (idx, field) in fields.iter().enumerate() {
        if field.kind == DialogFieldKind::Toggle {
            let is_on = field.default_value == "true";
            let cb = PixelRect {
                x: layout.inner_x,
                y: y.saturating_add(TOGGLE_ROW_H_PX.saturating_sub(CHECKBOX_SIZE_PX) / 2),
                width: CHECKBOX_SIZE_PX,
                height: CHECKBOX_SIZE_PX,
            };
            if is_on {
                painter.fill_rounded_rect(cb, CHECKBOX_RADIUS_PX, check_accent);
                let cx = f64::from(cb.x) + f64::from(cb.width) * 0.5;
                let cy = f64::from(cb.y) + f64::from(cb.height) * 0.5;
                draw_icon(
                    painter,
                    ChromeIcon::Check,
                    cx,
                    cy,
                    CHECKBOX_ICON_SIZE,
                    f64::from(ICON_STROKE_PX),
                    palette.on_accent,
                );
            } else {
                let cb_border = if dark {
                    palette.divider
                } else {
                    [0x94, 0xa3, 0xb8, 0xff]
                };
                painter.fill_rounded_rect(cb, CHECKBOX_RADIUS_PX, palette.omnibox_bg);
                painter.stroke_rounded_rect(cb, CHECKBOX_RADIUS_PX, 1.25, cb_border);
            }
            if idx == focused_index {
                painter.stroke_rounded_rect(
                    PixelRect {
                        x: cb.x.saturating_sub(2),
                        y: cb.y.saturating_sub(2),
                        width: cb.width.saturating_add(4),
                        height: cb.height.saturating_add(4),
                    },
                    CHECKBOX_RADIUS_PX + 2.0,
                    1.5,
                    tokens.focus_ring,
                );
            }
        } else {
            let input_y = y.saturating_add(FIELD_LABEL_H_PX);
            let input_rect = PixelRect {
                x: layout.inner_x,
                y: input_y,
                width: layout.inner_w,
                height: FIELD_INPUT_H_PX,
            };
            painter.fill_rounded_rect(input_rect, f64::from(RADIUS_CONTROL_PX), input_bg);
            let (stroke_w, stroke_color) = if idx == focused_index {
                (FOCUS_STROKE_PX, tokens.focus_ring)
            } else {
                (1.0, palette.divider)
            };
            painter.stroke_rounded_rect(
                input_rect,
                f64::from(RADIUS_CONTROL_PX),
                stroke_w,
                stroke_color,
            );
            if field.kind == DialogFieldKind::Select {
                let cx = f64::from(input_rect.x.saturating_add(input_rect.width)) - 18.0;
                let cy = f64::from(input_rect.y) + f64::from(input_rect.height) * 0.5;
                draw_icon(
                    painter,
                    ChromeIcon::ChevronDown,
                    cx,
                    cy,
                    SELECT_CHEVRON_SIZE,
                    f64::from(ICON_STROKE_PX),
                    palette.text_muted,
                );
            }
        }
        y = y
            .saturating_add(field_row_height(field.kind))
            .saturating_add(FIELD_ROW_GAP_PX);
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_buttons(
    painter: &mut VectorPainter,
    layout: &DialogLayout,
    field_count: usize,
    focused_index: usize,
    safety: DialogSafety,
    dark: bool,
    palette: &ChromePalette,
    tokens: &ThemeTokens,
) {
    let cancel_focused = focused_index == field_count;
    let primary_focused = focused_index == field_count + 1;

    painter.fill_rounded_rect(
        layout.cancel_btn,
        f64::from(RADIUS_CONTROL_PX),
        palette.panel,
    );
    let (cancel_stroke_w, cancel_stroke_color) = if cancel_focused {
        (1.5, tokens.focus_ring)
    } else {
        (1.0, palette.divider)
    };
    painter.stroke_rounded_rect(
        layout.cancel_btn,
        f64::from(RADIUS_CONTROL_PX),
        cancel_stroke_w,
        cancel_stroke_color,
    );

    let primary_fill = if safety == DialogSafety::Destructive {
        if dark {
            DANGER_FILL_DARK
        } else {
            DANGER_FILL_LIGHT
        }
    } else {
        tokens.focus_ring
    };
    painter.fill_rounded_rect(
        layout.primary_btn,
        f64::from(RADIUS_CONTROL_PX),
        primary_fill,
    );
    if primary_focused {
        painter.stroke_rounded_rect(
            layout.primary_btn,
            f64::from(RADIUS_CONTROL_PX),
            FOCUS_STROKE_PX,
            palette.text,
        );
    }
}

struct PaintBuf<'a> {
    buf: &'a mut [u8],
    phys_w: u32,
    phys_h: u32,
    s: f32,
}

impl PaintBuf<'_> {
    #[allow(clippy::too_many_arguments)]
    fn label(
        &mut self,
        x: u32,
        y: u32,
        max_w: u32,
        font_px: f32,
        font: ChromeFont,
        color: [u8; 4],
        text: &str,
    ) {
        draw_text_styled(
            self.buf,
            self.phys_w,
            self.phys_h,
            scale_u32(x, self.s),
            scale_u32(y, self.s),
            scale_u32(max_w, self.s),
            font_px * self.s,
            font,
            color,
            text,
        );
    }

    fn label_centered(
        &mut self,
        rect: PixelRect,
        font_px: f32,
        font: ChromeFont,
        color: [u8; 4],
        text: &str,
    ) {
        let text_w = measure_text_styled(font_px * self.s, font, text);
        let rect_x = scale_u32(rect.x, self.s);
        let rect_w = scale_u32(rect.width, self.s);
        let tx = rect_x.saturating_add(rect_w.saturating_sub(text_w) / 2);
        let ty = vertical_center_text_y(
            scale_u32(rect.y, self.s),
            scale_u32(rect.height, self.s),
            font_px * self.s,
            font,
        );
        draw_text_styled(
            self.buf,
            self.phys_w,
            self.phys_h,
            tx,
            ty,
            rect_w,
            font_px * self.s,
            font,
            color,
            text,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn label_vcentered(
        &mut self,
        x: u32,
        row_y: u32,
        row_h: u32,
        max_w: u32,
        font_px: f32,
        font: ChromeFont,
        color: [u8; 4],
        text: &str,
    ) {
        let ty = vertical_center_text_y(
            scale_u32(row_y, self.s),
            scale_u32(row_h, self.s),
            font_px * self.s,
            font,
        );
        draw_text_styled(
            self.buf,
            self.phys_w,
            self.phys_h,
            scale_u32(x, self.s),
            ty,
            scale_u32(max_w, self.s),
            font_px * self.s,
            font,
            color,
            text,
        );
    }
}

fn paint_dialog_text(
    pb: &mut PaintBuf<'_>,
    layout: &DialogLayout,
    spec: &DialogSpec,
    safety: DialogSafety,
    dark: bool,
    palette: &ChromePalette,
    tokens: &ThemeTokens,
) {
    let title_y = layout
        .title_y
        .saturating_add(TITLE_LINE_H_PX.saturating_sub(TITLE_FONT_PX as u32) / 2);
    pb.label(
        layout.inner_x,
        title_y,
        layout.inner_w,
        TITLE_FONT_PX,
        ChromeFont::Bold,
        palette.text,
        spec.title,
    );
    for (idx, line) in layout.body_lines.iter().enumerate() {
        let y = layout
            .body_y
            .saturating_add((idx as u32).saturating_mul(BODY_LINE_H_PX));
        pb.label(
            layout.inner_x,
            y,
            layout.inner_w,
            BODY_FONT_PX,
            ChromeFont::Regular,
            palette.text_muted,
            line,
        );
    }
    paint_field_labels(pb, layout, spec.fields, palette);

    pb.label_centered(
        layout.cancel_btn,
        BUTTON_FONT_PX,
        ChromeFont::Regular,
        palette.text,
        CANCEL_LABEL,
    );
    let primary_ink = if safety == DialogSafety::Destructive {
        if dark {
            DANGER_INK_DARK
        } else {
            DANGER_INK_LIGHT
        }
    } else {
        tokens.on_accent
    };
    pb.label_centered(
        layout.primary_btn,
        BUTTON_FONT_PX,
        ChromeFont::Bold,
        primary_ink,
        spec.primary_label,
    );
}

fn paint_field_labels(
    pb: &mut PaintBuf<'_>,
    layout: &DialogLayout,
    fields: &[DialogFieldSpec],
    palette: &ChromePalette,
) {
    let mut field_y = layout.fields_y;
    for field in fields {
        if field.kind == DialogFieldKind::Toggle {
            let label_offset = CHECKBOX_SIZE_PX.saturating_add(CHECKBOX_LABEL_GAP_PX);
            let max_w = layout.inner_w.saturating_sub(label_offset);
            pb.label_vcentered(
                layout.inner_x.saturating_add(label_offset),
                field_y,
                TOGGLE_ROW_H_PX,
                max_w,
                TOGGLE_LABEL_FONT_PX,
                ChromeFont::Regular,
                palette.text,
                field.label,
            );
        } else {
            pb.label(
                layout.inner_x,
                field_y,
                layout.inner_w,
                FIELD_LABEL_FONT_PX,
                ChromeFont::Medium,
                palette.text_muted,
                field.label,
            );
            let value_text = match field.kind {
                DialogFieldKind::Password => "••••••••",
                DialogFieldKind::Select => field
                    .default_value
                    .split(',')
                    .next()
                    .unwrap_or(field.default_value),
                DialogFieldKind::Text | DialogFieldKind::Toggle => field.default_value,
            };
            let trail = if field.kind == DialogFieldKind::Select {
                34
            } else {
                12
            };
            pb.label_vcentered(
                layout.inner_x.saturating_add(12),
                field_y.saturating_add(FIELD_LABEL_H_PX),
                FIELD_INPUT_H_PX,
                layout.inner_w.saturating_sub(12 + trail),
                FIELD_VALUE_FONT_PX,
                ChromeFont::Regular,
                palette.text,
                value_text,
            );
        }
        field_y = field_y
            .saturating_add(field_row_height(field.kind))
            .saturating_add(FIELD_ROW_GAP_PX);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_palette(dark: bool) -> ChromePalette {
        let t = if dark { DARK_TOKENS } else { LIGHT_TOKENS };
        ChromePalette {
            bg: t.shell,
            sidebar_bg: t.shell,
            sidebar_top: t.shell,
            omnibox_bg: t.panel,
            panel: t.panel,
            input_bg: t.canvas,
            input_border: t.separator,
            raised: t.raised,
            tint: t.tint,
            on_accent: t.on_accent,
            info: t.info,
            tab_active_bg: t.panel,
            hover_bg: t.hover,
            press_bg: t.raised,
            divider: t.separator,
            border_hairline: t.separator,
            text: t.ink,
            text_muted: t.secondary,
            tls_ok: t.success,
            tls_warn: t.warning,
            banner_bg: t.warning,
            banner_text: t.ink,
            content_bg: t.canvas,
            overlay_bg: t.panel,
            overlay_border: t.separator,
        }
    }

    #[test]
    fn all_54_dialog_ids_resolve() {
        assert_eq!(DIALOG_IDS.len(), 54);
        for &id in DIALOG_IDS {
            let spec = dialog_spec(id);
            assert!(spec.is_some(), "missing spec for dialog id: {id}");
            let spec = spec.unwrap_or_else(|| panic!("missing spec for {id}"));
            assert_eq!(spec.id, id);
            assert!(!spec.title.is_empty(), "empty title for {id}");
            assert!(!spec.primary_label.is_empty(), "empty primary for {id}");
            assert!(!spec.target_route.is_empty(), "empty route for {id}");
        }
        assert!(dialog_spec("nonexistent-dialog").is_none());
    }

    #[test]
    fn focus_trap_wraps_forward_and_backward() {
        let mut state = ModalDialogState::new();
        assert!(state.open("edit-profile"));
        // edit-profile has 2 fields -> slots: 0, 1, 2 (Cancel), 3 (Primary)
        assert_eq!(state.focused_index(), 0);
        state.focus_next();
        assert_eq!(state.focused_index(), 1);
        state.focus_next();
        assert_eq!(state.focused_index(), 2);
        state.focus_next();
        assert_eq!(state.focused_index(), 3);
        state.focus_next();
        assert_eq!(state.focused_index(), 0);

        state.focus_prev();
        assert_eq!(state.focused_index(), 3);
        state.focus_prev();
        assert_eq!(state.focused_index(), 2);
    }

    #[test]
    fn destructive_prompts_never_confirm_by_default_enter() {
        let destructive_ids = [
            "delete-profile",
            "reset",
            "clear",
            "process",
            "cert-warning",
            "leave",
        ];
        for id in destructive_ids {
            let spec = dialog_spec(id).unwrap_or_else(|| panic!("missing {id}"));
            assert_eq!(spec.safety, DialogSafety::Destructive);

            let mut state = ModalDialogState::new();
            assert!(state.open(id));
            assert_eq!(state.focused_index(), spec.fields.len());
            assert_eq!(state.handle_enter(), None);
            assert!(state.is_open());

            // Explicitly moving focus to Primary allows confirmation.
            state.focus_next();
            assert_eq!(state.focused_index(), spec.fields.len() + 1);
            let outcome = state.handle_enter();
            assert_eq!(
                outcome,
                Some(DialogOutcome::Confirmed {
                    id: id.to_owned(),
                    target_route: spec.target_route.to_owned(),
                })
            );
            assert!(!state.is_open());
        }
    }

    #[test]
    fn financial_and_agent_approval_block_default_enter() {
        for safety in [DialogSafety::Financial, DialogSafety::AgentApproval] {
            let mut state = ModalDialogState::new();
            assert!(state.open("confirm"));
            state.set_safety_override(safety);
            assert_eq!(state.focused_index(), 0);
            assert_eq!(state.handle_enter(), None);
            assert!(state.is_open());
        }
    }

    #[test]
    fn escape_cancels_and_closes_dialog() {
        let mut state = ModalDialogState::new();
        assert!(state.open("delete-profile"));
        assert!(state.is_open());
        assert_eq!(state.handle_escape(), DialogOutcome::Cancelled);
        assert!(!state.is_open());
        assert_eq!(state.active_id(), None);
    }

    #[test]
    fn paint_modal_dialog_renders_nonzero_pixels() {
        let mut state = ModalDialogState::new();
        assert!(state.open("delete-profile"));
        let w = 800u32;
        let h = 600u32;
        let mut buf = vec![0u8; (w * h * 4) as usize];
        let viewport = PixelRect {
            x: 0,
            y: 0,
            width: w,
            height: h,
        };
        paint_modal_dialog(&mut buf, w, h, viewport, 1.0, &state, &test_palette(false));
        let nonzero = buf.iter().filter(|&&b| b != 0).count();
        assert!(
            nonzero > 0,
            "expected rendered pixels in modal dialog buffer"
        );

        let center_idx = (((h / 2) * w + (w / 2)) * 4) as usize;
        assert!(
            buf[center_idx + 3] > 0,
            "center card pixel should be opaque"
        );
    }
}
