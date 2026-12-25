//! Painting routines for modal dialogs (backdrop scrim, card, fields, buttons, and text).

use crate::dialogs::{
    BODY_FONT_PX, BODY_LINE_H_PX, BUTTON_FONT_PX, CANCEL_LABEL, DialogFieldKind, DialogFieldSpec,
    DialogLayout, DialogSafety, DialogSpec, FIELD_INPUT_H_PX, FIELD_LABEL_H_PX, FIELD_ROW_GAP_PX,
    LEADING_ICON_SIZE, ModalDialogState, TITLE_LINE_H_PX, TOGGLE_ROW_H_PX, TOP_ICON_Y_PX,
    compute_dialog_layout, dialog_spec, field_row_height, is_dark_palette, resolve_tokens,
};
use crate::shell::font_vector::{
    UiFont, draw_text_styled, measure_text_styled, vertical_center_text_y,
};
use crate::shell::icons::{UiIcon, draw_icon};
use crate::shell::layout::PixelRect;
use crate::shell::paint::ShellPalette;
use crate::shell::vector::{VectorPainter, clamp_scale_factor, scale_u32};
use crate::tokens::{ICON_STROKE_PX, RADIUS_CONTROL_PX, ThemeTokens};

const DIALOG_CARD_RADIUS_PX: f64 = 18.0;
const TITLE_FONT_PX: f32 = 22.0;
const FIELD_LABEL_FONT_PX: f32 = 12.5;
const TOGGLE_LABEL_FONT_PX: f32 = 14.0;
const FIELD_VALUE_FONT_PX: f32 = 13.5;
const CHECKBOX_SIZE_PX: u32 = 16;
const CHECKBOX_RADIUS_PX: f64 = 4.0;
const CHECKBOX_LABEL_GAP_PX: u32 = 12;
const CHECKBOX_ICON_SIZE: f64 = 11.0;
const SELECT_CHEVRON_SIZE: f64 = 14.0;
const FOCUS_STROKE_PX: f64 = 2.0;
const DARK_INPUT_BG: [u8; 4] = [0x12, 0x18, 0x20, 0xff];
const CHECK_ACCENT_LIGHT: [u8; 4] = [0x0a, 0x7d, 0x66, 0xff];
const CHECK_ACCENT_DARK: [u8; 4] = [0x4e, 0xf7, 0xcf, 0xff];
const DANGER_FILL_LIGHT: [u8; 4] = [0xb9, 0x1c, 0x48, 0xff];
const DANGER_FILL_DARK: [u8; 4] = [0xf8, 0x71, 0x71, 0xff];
const DANGER_INK_LIGHT: [u8; 4] = [0xff, 0xff, 0xff, 0xff];
const DANGER_INK_DARK: [u8; 4] = [0x1a, 0x06, 0x0a, 0xff];

/// Paint the active modal dialog over `viewport` with a translucent scrim, centered card,
/// form fields, Cancel button, and Primary action button.
pub(crate) fn paint_modal_dialog(
    buf: &mut [u8],
    phys_w: u32,
    phys_h: u32,
    viewport: PixelRect,
    scale: f32,
    state: &ModalDialogState,
    palette: &ShellPalette,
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
    let safety = state.effective_safety(&spec);
    let dark = is_dark_palette(palette);
    let tokens = resolve_tokens(palette);
    let layout = compute_dialog_layout(viewport, &spec, safety);
    let s = clamp_scale_factor(scale);

    crate::shell::vector::blur_rgba_backdrop(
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
            UiIcon::AlertTriangle,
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
        state.focused_index(),
        dark,
        palette,
        tokens,
    );
    paint_buttons(
        &mut painter,
        &layout,
        spec.fields.len(),
        state.focused_index(),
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
    palette: &ShellPalette,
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
                    UiIcon::Check,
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
                    UiIcon::ChevronDown,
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
    palette: &ShellPalette,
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
        font: UiFont,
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
        font: UiFont,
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
        font: UiFont,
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
    palette: &ShellPalette,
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
        UiFont::Bold,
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
            UiFont::Regular,
            palette.text_muted,
            line,
        );
    }
    paint_field_labels(pb, layout, spec.fields, palette);

    pb.label_centered(
        layout.cancel_btn,
        BUTTON_FONT_PX,
        UiFont::Regular,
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
        UiFont::Bold,
        primary_ink,
        spec.primary_label,
    );
}

fn paint_field_labels(
    pb: &mut PaintBuf<'_>,
    layout: &DialogLayout,
    fields: &[DialogFieldSpec],
    palette: &ShellPalette,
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
                UiFont::Regular,
                palette.text,
                field.label,
            );
        } else {
            pb.label(
                layout.inner_x,
                field_y,
                layout.inner_w,
                FIELD_LABEL_FONT_PX,
                UiFont::Medium,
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
                UiFont::Regular,
                palette.text,
                value_text,
            );
        }
        field_y = field_y
            .saturating_add(field_row_height(field.kind))
            .saturating_add(FIELD_ROW_GAP_PX);
    }
}
