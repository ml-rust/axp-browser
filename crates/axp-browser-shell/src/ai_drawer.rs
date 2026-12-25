//! Opt-in AI assistant drawer state and vector renderer for the desktop shell.

use crate::shell::font_bitmap::{GLYPH_H, draw_text_rgba_scaled};
use crate::shell::layout::PixelRect;
use crate::shell::paint::ShellPalette;
use crate::shell::vector::{VectorPainter, clamp_scale_factor, lerp_rgba, scale_u32};

const DRAWER_MAX_W: u32 = 320;
const DRAWER_RADIUS: f64 = 12.0;
const PILL_RADIUS: f64 = 8.0;
const INPUT_H: u32 = 34;
const MAX_INPUT_CHARS: usize = 4096;
const MAX_MESSAGES: usize = 128;

/// Author role for a message displayed inside [`AiDrawerState`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AiRole {
    /// Prompt entered by the user.
    User,
    /// Response produced by the configured opt-in AI provider.
    Assistant,
    /// Security or opt-in status message emitted by the shell.
    System,
}

/// Single conversation entry inside [`AiDrawerState`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AiMessage {
    /// Sender role.
    pub role: AiRole,
    /// Message text rendered inside the drawer.
    pub text: String,
    /// Whether untrusted page content attached to this message was prompt-injection framed.
    pub prompt_injection_framed: bool,
}

/// Opt-in AI assistant drawer state. Disabled and closed by default.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AiDrawerState {
    /// Explicit user opt-in flag (`false` by default).
    pub enabled: bool,
    /// Whether the right-docked drawer is currently visible.
    pub open: bool,
    /// Current draft prompt input.
    pub input: String,
    /// Conversation history shown inside the drawer.
    pub messages: Vec<AiMessage>,
    /// Indicator that untrusted page context is delimited against prompt injection.
    pub prompt_injection_framed: bool,
}

impl Default for AiDrawerState {
    fn default() -> Self {
        Self::new()
    }
}

impl AiDrawerState {
    /// Create a disabled, closed AI drawer with prompt-injection framing enabled.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            enabled: false,
            open: false,
            input: String::new(),
            messages: Vec::new(),
            prompt_injection_framed: true,
        }
    }

    /// Enable or disable AI assistance explicitly.
    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
    }

    /// Toggle drawer visibility (`Ctrl+Shift+A`).
    pub fn toggle(&mut self) {
        self.open = !self.open;
    }

    /// Append sanitized text to the prompt draft buffer, capped at `MAX_INPUT_CHARS`.
    pub fn push_input(&mut self, text: &str) {
        let mut count = self.input.chars().count();
        for ch in text.chars() {
            if count >= MAX_INPUT_CHARS {
                break;
            }
            if !ch.is_control() {
                self.input.push(ch);
                count += 1;
            }
        }
    }

    /// Remove the last character from the prompt draft buffer.
    pub fn pop_input(&mut self) {
        self.input.pop();
    }

    /// Submit the draft prompt if and only if AI is explicitly opted in and input is non-empty.
    ///
    /// Returns `None` when disabled or when the draft is blank.
    pub fn submit_prompt(&mut self) -> Option<String> {
        if !self.enabled {
            return None;
        }
        let trimmed = self.input.trim();
        if trimmed.is_empty() {
            return None;
        }
        let prompt = trimmed.to_owned();
        self.input.clear();
        self.push_message(AiRole::User, prompt.clone());
        Some(prompt)
    }

    /// Append an assistant response marked with the active framing state.
    ///
    /// Ignored when AI assistance is disabled.
    pub fn push_assistant_reply(&mut self, text: impl Into<String>) {
        if !self.enabled {
            return;
        }
        self.push_message(AiRole::Assistant, text.into());
    }

    fn push_message(&mut self, role: AiRole, text: String) {
        if self.messages.len() >= MAX_MESSAGES {
            let overflow = self.messages.len() - MAX_MESSAGES + 1;
            self.messages.drain(..overflow);
        }
        self.messages.push(AiMessage {
            role,
            text,
            prompt_injection_framed: self.prompt_injection_framed,
        });
    }

    /// Clear all stored drawer messages.
    pub fn clear_history(&mut self) {
        self.messages.clear();
    }
}

/// Compute the right-docked drawer rectangle within `content_rect`.
#[must_use]
pub fn ai_drawer_rect(content_rect: PixelRect) -> PixelRect {
    let w = DRAWER_MAX_W.min(content_rect.width / 2);
    PixelRect {
        x: content_rect
            .x
            .saturating_add(content_rect.width.saturating_sub(w)),
        y: content_rect.y,
        width: w,
        height: content_rect.height,
    }
}

/// Paint the vector AI drawer overlay when `drawer.open` is `true`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_ai_drawer(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    drawer: &AiDrawerState,
    content_rect: PixelRect,
    palette: &ShellPalette,
    accent: [u8; 4],
    scale: f32,
) {
    if !drawer.open || content_rect.width < 120 || content_rect.height < 120 {
        return;
    }
    let s = clamp_scale_factor(scale);
    let rect = ai_drawer_rect(content_rect);
    let pad = 12u32;
    let inner_w = rect.width.saturating_sub(pad.saturating_mul(2));
    let mut painter = VectorPainter::new(cw, ch);
    painter.set_scale(s);

    painter.draw_shadow_stack(rect, DRAWER_RADIUS, 0.55);
    painter.fill_rounded_rect(rect, DRAWER_RADIUS, palette.overlay_bg);
    painter.stroke_rounded_rect(rect, DRAWER_RADIUS, 1.0, palette.overlay_border);

    let status_rect = PixelRect {
        x: rect.x.saturating_add(pad),
        y: rect.y.saturating_add(34),
        width: inner_w,
        height: 22,
    };
    let status_tint = if drawer.enabled {
        lerp_rgba(palette.omnibox_bg, palette.tls_ok, 0.22)
    } else {
        lerp_rgba(palette.omnibox_bg, palette.tls_warn, 0.22)
    };
    painter.fill_rounded_rect(status_rect, PILL_RADIUS, status_tint);

    let mut msg_y = status_rect.y.saturating_add(status_rect.height + 8);
    if drawer.prompt_injection_framed {
        let frame_badge = PixelRect {
            x: rect.x.saturating_add(pad),
            y: msg_y,
            width: inner_w,
            height: 20,
        };
        painter.fill_rounded_rect(
            frame_badge,
            PILL_RADIUS,
            lerp_rgba(palette.omnibox_bg, accent, 0.16),
        );
        msg_y = msg_y.saturating_add(28);
    }

    let input_rect = PixelRect {
        x: rect.x.saturating_add(pad),
        y: rect
            .y
            .saturating_add(rect.height.saturating_sub(INPUT_H + pad)),
        width: inner_w,
        height: INPUT_H,
    };
    let msg_limit_y = input_rect.y.saturating_sub(8);
    let mut card_y = msg_y;
    let visible = visible_tail(&drawer.messages, 6);
    for msg in visible {
        if card_y.saturating_add(38) > msg_limit_y {
            break;
        }
        let card = PixelRect {
            x: rect.x.saturating_add(pad),
            y: card_y,
            width: inner_w,
            height: 36,
        };
        let bg = match msg.role {
            AiRole::User => lerp_rgba(palette.input_bg, accent, 0.14),
            AiRole::Assistant => palette.omnibox_bg,
            AiRole::System => palette.hover_bg,
        };
        painter.fill_rounded_rect(card, PILL_RADIUS, bg);
        painter.stroke_rounded_rect(card, PILL_RADIUS, 1.0, palette.divider);
        card_y = card_y.saturating_add(42);
    }

    painter.fill_rounded_rect(input_rect, PILL_RADIUS, palette.input_bg);
    let input_border = if drawer.enabled {
        accent
    } else {
        palette.input_border
    };
    painter.stroke_rounded_rect(input_rect, PILL_RADIUS, 1.0, input_border);
    painter.render_into_rgba(buf, cw, ch);

    draw_ai_drawer_labels(buf, cw, ch, drawer, rect, input_rect, palette, visible, s);
}

#[allow(clippy::too_many_arguments)]
fn draw_ai_drawer_labels(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    drawer: &AiDrawerState,
    rect: PixelRect,
    input_rect: PixelRect,
    palette: &ShellPalette,
    visible: &[AiMessage],
    s: f32,
) {
    let pad = 12u32;
    let inner_w = rect.width.saturating_sub(pad.saturating_mul(2));
    let x = rect.x.saturating_add(pad);
    draw_text_rgba_scaled(
        buf,
        cw,
        ch,
        scale_u32(x, s),
        scale_u32(rect.y.saturating_add(12), s),
        scale_u32(inner_w, s),
        s,
        palette.text,
        "AI ASSISTANT (CTRL+SHIFT+A)",
    );

    let status_label = if drawer.enabled {
        "OPT-IN ENABLED"
    } else {
        "OPT-IN REQUIRED (DISABLED)"
    };
    let status_color = if drawer.enabled {
        palette.tls_ok
    } else {
        palette.tls_warn
    };
    draw_text_rgba_scaled(
        buf,
        cw,
        ch,
        scale_u32(x.saturating_add(8), s),
        scale_u32(rect.y.saturating_add(34 + (22 - GLYPH_H) / 2), s),
        scale_u32(inner_w.saturating_sub(16), s),
        s,
        status_color,
        status_label,
    );

    let mut card_y = rect.y.saturating_add(64);
    if drawer.prompt_injection_framed {
        draw_text_rgba_scaled(
            buf,
            cw,
            ch,
            scale_u32(x.saturating_add(8), s),
            scale_u32(card_y.saturating_add((20 - GLYPH_H) / 2), s),
            scale_u32(inner_w.saturating_sub(16), s),
            s,
            palette.text,
            "UNTRUSTED CONTENT FRAMED",
        );
        card_y = card_y.saturating_add(28);
    }

    let msg_limit_y = input_rect.y.saturating_sub(8);
    draw_ai_drawer_messages(
        buf,
        cw,
        ch,
        x,
        inner_w,
        card_y,
        msg_limit_y,
        palette,
        visible,
        s,
    );
    draw_ai_drawer_input_label(buf, cw, ch, drawer, input_rect, palette, s);
}

#[allow(clippy::too_many_arguments)]
fn draw_ai_drawer_messages(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    x: u32,
    inner_w: u32,
    mut card_y: u32,
    msg_limit_y: u32,
    palette: &ShellPalette,
    visible: &[AiMessage],
    s: f32,
) {
    for msg in visible {
        if card_y.saturating_add(38) > msg_limit_y {
            break;
        }
        let prefix = match msg.role {
            AiRole::User => "YOU: ",
            AiRole::Assistant => "AI: ",
            AiRole::System => "SYS: ",
        };
        draw_text_rgba_scaled(
            buf,
            cw,
            ch,
            scale_u32(x.saturating_add(8), s),
            scale_u32(card_y.saturating_add(12), s),
            scale_u32(inner_w.saturating_sub(16), s),
            s,
            palette.text,
            &format!("{prefix}{}", msg.text),
        );
        card_y = card_y.saturating_add(42);
    }
}

fn draw_ai_drawer_input_label(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    drawer: &AiDrawerState,
    input_rect: PixelRect,
    palette: &ShellPalette,
    s: f32,
) {
    let prompt_text = if drawer.input.is_empty() {
        if drawer.enabled {
            "Ask about this page..."
        } else {
            "Enable AI opt-in to chat"
        }
    } else {
        drawer.input.as_str()
    };
    let prompt_color = if drawer.input.is_empty() {
        palette.text_muted
    } else {
        palette.text
    };
    draw_text_rgba_scaled(
        buf,
        cw,
        ch,
        scale_u32(input_rect.x.saturating_add(10), s),
        scale_u32(
            input_rect
                .y
                .saturating_add(input_rect.height.saturating_sub(GLYPH_H) / 2),
            s,
        ),
        scale_u32(input_rect.width.saturating_sub(20), s),
        s,
        prompt_color,
        prompt_text,
    );
}

fn visible_tail(messages: &[AiMessage], max: usize) -> &[AiMessage] {
    let start = messages.len().saturating_sub(max);
    &messages[start..]
}
