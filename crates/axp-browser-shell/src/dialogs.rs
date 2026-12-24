//! Modal dialog state machine, focus-trap navigation, safe `Enter` handling, and painting.

use crate::chrome::PixelRect;
use crate::chrome_font::{GLYPH_ADVANCE, GLYPH_H, draw_text_rgba_scaled};
use crate::chrome_paint::ChromePalette;
use crate::chrome_vector::{VectorPainter, clamp_scale_factor, scale_u32};
pub use crate::dialog_specs::{
    DIALOG_IDS, DialogFieldKind, DialogFieldSpec, DialogSafety, DialogSpec, dialog_spec,
};
use crate::tokens::{DARK_TOKENS, LIGHT_TOKENS, RADIUS_CONTROL_PX, RADIUS_PANEL_PX, ThemeTokens};

const DIALOG_WIDTH_PX: u32 = 440;
const DIALOG_MARGIN_PX: u32 = 16;
const DIALOG_PAD_PX: u32 = 24;
const TITLE_FONT_PX: f32 = 18.0;
const BASE_FONT_PX: f32 = 11.0;
const TITLE_LINE_H_PX: u32 = 26;
const BODY_LINE_H_PX: u32 = 16;
const SECTION_GAP_PX: u32 = 12;
const FIELD_LABEL_H_PX: u32 = 14;
const FIELD_INPUT_H_PX: u32 = 34;
const FIELD_ROW_GAP_PX: u32 = 10;
const BUTTON_H_PX: u32 = 36;
const BUTTON_GAP_PX: u32 = 10;
const BUTTON_PAD_X_PX: u32 = 18;
const BUTTON_TEXT_VISUAL_H_PX: u32 = 10;
const CANCEL_LABEL: &str = "Cancel";
const FOCUS_STROKE_PX: f64 = 2.0;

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

fn resolve_tokens(palette: &ChromePalette) -> &'static ThemeTokens {
    let sum = u32::from(palette.bg[0]) + u32::from(palette.bg[1]) + u32::from(palette.bg[2]);
    if sum < 384 {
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

fn measure_card_height(body_line_count: usize, field_count: usize) -> u32 {
    let mut h = DIALOG_PAD_PX.saturating_mul(2);
    h = h.saturating_add(TITLE_LINE_H_PX);
    if body_line_count > 0 {
        h = h
            .saturating_add(SECTION_GAP_PX / 2)
            .saturating_add((body_line_count as u32).saturating_mul(BODY_LINE_H_PX));
    }
    if field_count > 0 {
        let row_h = FIELD_LABEL_H_PX.saturating_add(FIELD_INPUT_H_PX);
        h = h
            .saturating_add(SECTION_GAP_PX)
            .saturating_add((field_count as u32).saturating_mul(row_h))
            .saturating_add(((field_count - 1) as u32).saturating_mul(FIELD_ROW_GAP_PX));
    }
    h.saturating_add(SECTION_GAP_PX + 4)
        .saturating_add(BUTTON_H_PX)
}

fn button_width(label: &str) -> u32 {
    let text_w = crate::chrome_font_vector::measure_text_width(label, 1.0).ceil() as u32;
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

fn compute_dialog_layout(viewport: PixelRect, spec: &DialogSpec) -> DialogLayout {
    let max_w = viewport
        .width
        .saturating_sub(DIALOG_MARGIN_PX.saturating_mul(2));
    let card_w = DIALOG_WIDTH_PX.min(max_w.max(1));
    let inner_w = card_w.saturating_sub(DIALOG_PAD_PX.saturating_mul(2));
    let max_chars = (inner_w / GLYPH_ADVANCE.max(1)) as usize;
    let body_lines = wrap_lines(spec.body, max_chars);
    let card_h = measure_card_height(body_lines.len(), spec.fields.len()).min(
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
    let title_y = card.y.saturating_add(DIALOG_PAD_PX);
    let body_y = title_y
        .saturating_add(TITLE_LINE_H_PX)
        .saturating_add(SECTION_GAP_PX / 2);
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
    let tokens = resolve_tokens(palette);
    let layout = compute_dialog_layout(viewport, &spec);
    let s = clamp_scale_factor(scale);

    let mut painter = VectorPainter::new(phys_w, phys_h);
    painter.set_scale(s);

    // Translucent backdrop scrim blocking parent interaction visually.
    painter.fill_rounded_rect(viewport, 0.0, tokens.scrim);

    // Centered 440px panel card with drop shadow and hairline divider stroke.
    painter.draw_shadow_stack(layout.card, f64::from(RADIUS_PANEL_PX), 1.0);
    painter.fill_rounded_rect(layout.card, f64::from(RADIUS_PANEL_PX), palette.omnibox_bg);
    painter.stroke_rounded_rect(
        layout.card,
        f64::from(RADIUS_PANEL_PX),
        1.0,
        palette.divider,
    );

    paint_field_boxes(
        &mut painter,
        &layout,
        spec.fields,
        state.focused_index,
        palette,
        tokens,
    );
    paint_buttons(
        &mut painter,
        &layout,
        spec.fields.len(),
        state.focused_index,
        safety,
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
    paint_dialog_text(&mut pb, &layout, &spec, safety, palette, tokens);
}

fn paint_field_boxes(
    painter: &mut VectorPainter,
    layout: &DialogLayout,
    fields: &[DialogFieldSpec],
    focused_index: usize,
    palette: &ChromePalette,
    tokens: &ThemeTokens,
) {
    let mut y = layout.fields_y;
    for (idx, field) in fields.iter().enumerate() {
        let input_y = y.saturating_add(FIELD_LABEL_H_PX);
        let input_rect = PixelRect {
            x: layout.inner_x,
            y: input_y,
            width: layout.inner_w,
            height: FIELD_INPUT_H_PX,
        };
        painter.fill_rounded_rect(input_rect, f64::from(RADIUS_CONTROL_PX), palette.input_bg);
        let (stroke_w, stroke_color) = if idx == focused_index {
            (FOCUS_STROKE_PX, tokens.focus_ring)
        } else {
            (1.0, palette.input_border)
        };
        painter.stroke_rounded_rect(
            input_rect,
            f64::from(RADIUS_CONTROL_PX),
            stroke_w,
            stroke_color,
        );
        if field.kind == DialogFieldKind::Toggle {
            let knob_x = if field.default_value == "true" {
                input_rect.x.saturating_add(22)
            } else {
                input_rect.x.saturating_add(8)
            };
            let track = PixelRect {
                x: input_rect.x.saturating_add(8),
                y: input_rect.y.saturating_add(9),
                width: 30,
                height: 16,
            };
            let track_fill = if field.default_value == "true" {
                tokens.focus_ring
            } else {
                palette.divider
            };
            painter.fill_rounded_rect(track, 8.0, track_fill);
            let knob = PixelRect {
                x: knob_x,
                y: input_rect.y.saturating_add(11),
                width: 12,
                height: 12,
            };
            painter.fill_rounded_rect(knob, 6.0, tokens.on_accent);
        }
        y = y.saturating_add(FIELD_LABEL_H_PX + FIELD_INPUT_H_PX + FIELD_ROW_GAP_PX);
    }
}

fn paint_buttons(
    painter: &mut VectorPainter,
    layout: &DialogLayout,
    field_count: usize,
    focused_index: usize,
    safety: DialogSafety,
    palette: &ChromePalette,
    tokens: &ThemeTokens,
) {
    let cancel_focused = focused_index == field_count;
    let primary_focused = focused_index == field_count + 1;

    painter.fill_rounded_rect(
        layout.cancel_btn,
        f64::from(RADIUS_CONTROL_PX),
        palette.raised,
    );
    let (cancel_sw, cancel_sc) = if cancel_focused {
        (FOCUS_STROKE_PX, tokens.focus_ring)
    } else {
        (1.0, palette.divider)
    };
    painter.stroke_rounded_rect(
        layout.cancel_btn,
        f64::from(RADIUS_CONTROL_PX),
        cancel_sw,
        cancel_sc,
    );

    let primary_fill = if safety == DialogSafety::Destructive {
        tokens.danger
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
    fn label(&mut self, x: u32, y: u32, max_w: u32, color: [u8; 4], text: &str) {
        draw_text_rgba_scaled(
            self.buf,
            self.phys_w,
            self.phys_h,
            scale_u32(x, self.s),
            scale_u32(y, self.s),
            scale_u32(max_w, self.s),
            self.s,
            color,
            text,
        );
    }

    fn label_scaled(
        &mut self,
        x: u32,
        y: u32,
        max_w: u32,
        text_scale: f32,
        color: [u8; 4],
        text: &str,
    ) {
        draw_text_rgba_scaled(
            self.buf,
            self.phys_w,
            self.phys_h,
            scale_u32(x, self.s),
            scale_u32(y, self.s),
            scale_u32(max_w, self.s),
            self.s * text_scale,
            color,
            text,
        );
    }

    fn label_centered(&mut self, rect: PixelRect, color: [u8; 4], text: &str) {
        let text_w = crate::chrome_font_vector::measure_text_width(text, self.s);
        let rect_x = rect.x as f32 * self.s;
        let rect_w = rect.width as f32 * self.s;
        let tx = (rect_x + (rect_w - text_w).max(0.0) * 0.5).round().max(0.0) as u32;
        let ty = scale_u32(
            rect.y
                .saturating_add(rect.height.saturating_sub(BUTTON_TEXT_VISUAL_H_PX) / 2),
            self.s,
        );
        draw_text_rgba_scaled(
            self.buf,
            self.phys_w,
            self.phys_h,
            tx,
            ty,
            rect_w.ceil().max(1.0) as u32,
            self.s,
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
    palette: &ChromePalette,
    tokens: &ThemeTokens,
) {
    let title_color = if safety == DialogSafety::Destructive {
        tokens.danger
    } else {
        palette.text
    };
    let title_scale = TITLE_FONT_PX / BASE_FONT_PX;
    pb.label_scaled(
        layout.inner_x,
        layout.title_y,
        layout.inner_w,
        title_scale,
        title_color,
        spec.title,
    );
    for (idx, line) in layout.body_lines.iter().enumerate() {
        let y = layout
            .body_y
            .saturating_add((idx as u32).saturating_mul(BODY_LINE_H_PX));
        pb.label(layout.inner_x, y, layout.inner_w, palette.text_muted, line);
    }
    paint_field_labels(pb, layout, spec.fields, palette);

    pb.label_centered(layout.cancel_btn, palette.text, CANCEL_LABEL);
    pb.label_centered(layout.primary_btn, tokens.on_accent, spec.primary_label);
}

fn paint_field_labels(
    pb: &mut PaintBuf<'_>,
    layout: &DialogLayout,
    fields: &[DialogFieldSpec],
    palette: &ChromePalette,
) {
    let mut field_y = layout.fields_y;
    for field in fields {
        pb.label(
            layout.inner_x,
            field_y,
            layout.inner_w,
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
            DialogFieldKind::Toggle => {
                if field.default_value == "true" {
                    "On"
                } else {
                    "Off"
                }
            }
            DialogFieldKind::Text => field.default_value,
        };
        let value_x = layout
            .inner_x
            .saturating_add(if field.kind == DialogFieldKind::Toggle {
                46
            } else {
                10
            });
        let value_y = field_y
            .saturating_add(FIELD_LABEL_H_PX)
            .saturating_add((FIELD_INPUT_H_PX.saturating_sub(GLYPH_H)) / 2);
        pb.label(
            value_x,
            value_y,
            layout.inner_w.saturating_sub(56),
            palette.text,
            value_text,
        );
        field_y = field_y.saturating_add(FIELD_LABEL_H_PX + FIELD_INPUT_H_PX + FIELD_ROW_GAP_PX);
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
            omnibox_bg: t.panel,
            input_bg: t.canvas,
            input_border: t.separator,
            raised: t.raised,
            tint: t.tint,
            on_accent: t.on_accent,
            info: t.info,
            tab_bg: t.raised,
            tab_active_bg: t.panel,
            hover_bg: t.hover,
            press_bg: t.raised,
            divider: t.separator,
            text: t.ink,
            text_muted: t.secondary,
            tls_ok: t.success,
            tls_warn: t.warning,
            banner_bg: t.warning,
            banner_text: t.ink,
            banner_pill_bg: t.raised,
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
