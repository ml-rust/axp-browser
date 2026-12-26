//! Modal dialog state machine, focus-trap navigation, safe `Enter` handling, and layout.

pub use crate::dialog_fields::{DynamicDialogField, DynamicDialogSpec, dialog_spec_for_state};
use crate::dialog_fields::{default_field_value, field_options};
#[cfg(test)]
use crate::dialog_paint::paint_modal_dialog;
pub use crate::dialog_specs::{
    DIALOG_IDS, DialogFieldKind, DialogFieldSpec, DialogSafety, DialogSpec, dialog_spec,
};
use crate::model::ShellState;
use crate::shell::font_bitmap::GLYPH_ADVANCE;
use crate::shell::font_vector::{UiFont, measure_text_styled};
use crate::shell::layout::PixelRect;
use crate::shell::paint::ShellPalette;
use crate::tokens::{DARK_TOKENS, LIGHT_TOKENS, ThemeTokens};

const DIALOG_WIDTH_PX: u32 = 440;
const DIALOG_MARGIN_PX: u32 = 16;
const DIALOG_PAD_PX: u32 = 28;
pub(crate) const BODY_FONT_PX: f32 = 14.0;
pub(crate) const BUTTON_FONT_PX: f32 = 14.0;
pub(crate) const TITLE_LINE_H_PX: u32 = 28;
pub(crate) const BODY_LINE_H_PX: u32 = 22;
const BODY_GAP_PX: u32 = 8;
const SECTION_GAP_PX: u32 = 14;
pub(crate) const FIELD_LABEL_H_PX: u32 = 18;
pub(crate) const FIELD_INPUT_H_PX: u32 = 42;
pub(crate) const TOGGLE_ROW_H_PX: u32 = 34;
pub(crate) const FIELD_ROW_GAP_PX: u32 = 8;
pub(crate) const TOP_ICON_Y_PX: u32 = 26;
pub(crate) const LEADING_ICON_SIZE: f64 = 24.0;
const LEADING_ICON_GAP_PX: u32 = 14;
const BUTTON_H_PX: u32 = 40;
const BUTTON_GAP_PX: u32 = 10;
const BUTTON_PAD_X_PX: u32 = 18;
pub(crate) const CANCEL_LABEL: &str = "Cancel";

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
    field_values: Vec<String>,
}

impl ModalDialogState {
    /// Create a closed modal dialog state.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            active_id: None,
            focused_index: 0,
            safety_override: None,
            field_values: Vec::new(),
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
        self.field_values = spec.fields.iter().map(default_field_value).collect();
        true
    }

    /// Open a dialog from a precomputed `DynamicDialogSpec`.
    pub fn open_from_spec(&mut self, spec: DynamicDialogSpec) {
        let field_count = spec.fields.len();
        self.focused_index = initial_focus_slot(spec.safety, field_count);
        self.active_id = Some(spec.id.to_owned());
        self.safety_override = None;
        self.field_values = spec.fields.into_iter().map(|f| f.value).collect();
    }

    /// Open a dialog by `id` with field values initialized from live [`ShellState`].
    pub fn open_for_state(&mut self, id: &str, state: &ShellState) -> bool {
        let Some(spec) = dialog_spec_for_state(id, state) else {
            return false;
        };
        self.open_from_spec(spec);
        true
    }

    /// Close the active dialog and reset focus and field buffers.
    pub fn close(&mut self) {
        self.active_id = None;
        self.focused_index = 0;
        self.safety_override = None;
        self.field_values.clear();
    }

    /// Return all editable field values for the active dialog.
    #[must_use]
    pub fn field_values(&self) -> &[String] {
        &self.field_values
    }

    /// Return the current value for field `index`, if present.
    #[must_use]
    pub fn field_value(&self, index: usize) -> Option<&str> {
        self.field_values.get(index).map(String::as_str)
    }

    /// Set the focused slot index directly (clamped to valid slot bounds).
    pub fn set_focused_index(&mut self, index: usize) {
        let total = self.total_slots();
        if total > 0 {
            self.focused_index = index.min(total - 1);
        }
    }

    /// Append printable characters into the currently focused text/password field.
    pub fn insert_text(&mut self, text: &str) -> bool {
        let Some(spec) = self.active_id.as_deref().and_then(dialog_spec) else {
            return false;
        };
        let Some(field) = spec.fields.get(self.focused_index) else {
            return false;
        };
        if !matches!(
            field.kind,
            DialogFieldKind::Text | DialogFieldKind::Password
        ) {
            return false;
        }
        let clean: String = text.chars().filter(|c| !c.is_control()).collect();
        if clean.is_empty() {
            return false;
        }
        if let Some(buf) = self.field_values.get_mut(self.focused_index) {
            buf.push_str(&clean);
            return true;
        }
        false
    }

    /// Delete the last character in the currently focused text/password field.
    pub fn backspace(&mut self) -> bool {
        let Some(spec) = self.active_id.as_deref().and_then(dialog_spec) else {
            return false;
        };
        let Some(field) = spec.fields.get(self.focused_index) else {
            return false;
        };
        if !matches!(
            field.kind,
            DialogFieldKind::Text | DialogFieldKind::Password
        ) {
            return false;
        }
        self.field_values
            .get_mut(self.focused_index)
            .and_then(String::pop)
            .is_some()
    }

    /// Toggle a focused `Toggle` field or cycle options on a focused `Select` field.
    pub fn toggle_or_cycle_focused_field(&mut self, state: Option<&ShellState>) -> bool {
        self.toggle_or_cycle_field(self.focused_index, state)
    }

    /// Toggle a `Toggle` field or cycle options on a `Select` field at `index`.
    pub fn toggle_or_cycle_field(&mut self, index: usize, state: Option<&ShellState>) -> bool {
        let Some(id) = self.active_id.as_deref() else {
            return false;
        };
        let (kind, options) = if let Some(st) = state
            && let Some(dyn_spec) = dialog_spec_for_state(id, st)
            && let Some(f) = dyn_spec.fields.get(index)
        {
            (f.kind, f.options.clone())
        } else if let Some(spec) = dialog_spec(id)
            && let Some(f) = spec.fields.get(index)
        {
            (f.kind, field_options(f))
        } else {
            return false;
        };
        let Some(val) = self.field_values.get_mut(index) else {
            return false;
        };
        match kind {
            DialogFieldKind::Toggle => {
                *val = if val == "true" {
                    "false".to_owned()
                } else {
                    "true".to_owned()
                };
                true
            }
            DialogFieldKind::Select if !options.is_empty() => {
                let pos = options.iter().position(|o| o == val).unwrap_or(0);
                let next = (pos + 1) % options.len();
                *val = options[next].clone();
                true
            }
            _ => false,
        }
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

    pub(crate) fn effective_safety(&self, spec: &DialogSpec) -> DialogSafety {
        self.safety_override.unwrap_or(spec.safety)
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

pub(crate) fn is_dark_palette(palette: &ShellPalette) -> bool {
    u32::from(palette.bg[0]) + u32::from(palette.bg[1]) + u32::from(palette.bg[2]) < 384
}

pub(crate) fn resolve_tokens(palette: &ShellPalette) -> &'static ThemeTokens {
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

pub(crate) fn field_row_height(kind: DialogFieldKind) -> u32 {
    if kind == DialogFieldKind::Toggle {
        TOGGLE_ROW_H_PX
    } else {
        FIELD_LABEL_H_PX.saturating_add(FIELD_INPUT_H_PX)
    }
}

fn measure_card_height(
    body_line_count: usize,
    field_kinds: &[DialogFieldKind],
    has_icon: bool,
) -> u32 {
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
    if !field_kinds.is_empty() {
        h = h.saturating_add(SECTION_GAP_PX);
        for (idx, kind) in field_kinds.iter().enumerate() {
            if idx > 0 {
                h = h.saturating_add(FIELD_ROW_GAP_PX);
            }
            h = h.saturating_add(field_row_height(*kind));
        }
    }
    h.saturating_add(SECTION_GAP_PX + 6)
        .saturating_add(BUTTON_H_PX)
}

fn button_width(label: &str) -> u32 {
    let text_w = measure_text_styled(BUTTON_FONT_PX, UiFont::SemiBold, label);
    text_w
        .saturating_add(BUTTON_PAD_X_PX.saturating_mul(2))
        .max(84)
}

pub(crate) struct DialogLayout {
    pub(crate) card: PixelRect,
    pub(crate) inner_x: u32,
    pub(crate) inner_w: u32,
    pub(crate) title_y: u32,
    pub(crate) body_y: u32,
    pub(crate) fields_y: u32,
    pub(crate) cancel_btn: PixelRect,
    pub(crate) primary_btn: PixelRect,
    pub(crate) body_lines: Vec<String>,
}

#[cfg(test)]
pub(crate) fn compute_dialog_layout(
    viewport: PixelRect,
    spec: &DialogSpec,
    safety: DialogSafety,
) -> DialogLayout {
    let kinds: Vec<DialogFieldKind> = spec.fields.iter().map(|f| f.kind).collect();
    compute_dialog_layout_parts(
        viewport,
        spec.body,
        spec.primary_label,
        CANCEL_LABEL,
        &kinds,
        safety,
    )
}

pub(crate) fn compute_dynamic_dialog_layout(
    viewport: PixelRect,
    spec: &DynamicDialogSpec,
    safety: DialogSafety,
) -> DialogLayout {
    let kinds: Vec<DialogFieldKind> = spec.fields.iter().map(|f| f.kind).collect();
    compute_dialog_layout_parts(
        viewport,
        &spec.body,
        &spec.primary_label,
        &spec.cancel_label,
        &kinds,
        safety,
    )
}

fn compute_dialog_layout_parts(
    viewport: PixelRect,
    body: &str,
    primary_label: &str,
    cancel_label: &str,
    field_kinds: &[DialogFieldKind],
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
    let body_lines = wrap_lines(body, max_chars);
    let card_h = measure_card_height(body_lines.len(), field_kinds, has_icon).min(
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
    let primary_w = button_width(primary_label).min(inner_w / 2 + 24);
    let cancel_w =
        button_width(cancel_label).min(inner_w.saturating_sub(primary_w + BUTTON_GAP_PX));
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

/// Compute logical bounding rectangles for each field row in a modal dialog layout.
pub(crate) fn compute_dialog_field_rects(
    layout: &DialogLayout,
    fields: &[DynamicDialogField],
) -> Vec<PixelRect> {
    let mut rects = Vec::with_capacity(fields.len());
    let mut y = layout.fields_y;
    for field in fields {
        let h = field_row_height(field.kind);
        rects.push(PixelRect {
            x: layout.inner_x,
            y,
            width: layout.inner_w,
            height: h,
        });
        y = y.saturating_add(h).saturating_add(FIELD_ROW_GAP_PX);
    }
    rects
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_palette(dark: bool) -> ShellPalette {
        let t = if dark { DARK_TOKENS } else { LIGHT_TOKENS };
        ShellPalette {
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
    fn all_60_dialog_ids_resolve() {
        assert_eq!(DIALOG_IDS.len(), 60);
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
