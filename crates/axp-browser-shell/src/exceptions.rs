//! Exception surface specifications, toast notification queue, and floating toast painter.

use std::collections::VecDeque;

use crate::chrome::PixelRect;
use crate::chrome_font::{GLYPH_H, draw_text_rgba_scaled};
use crate::chrome_font_vector::{draw_text_vector_rgba_scaled, measure_text_width};
use crate::chrome_icons::{ChromeIcon, draw_icon};
use crate::chrome_paint::ChromePalette;
use crate::chrome_vector::{VectorPainter, clamp_scale_factor, scale_u32};
use crate::tokens::{DARK_TOKENS, ICON_STROKE_PX, LIGHT_TOKENS, RADIUS_PANEL_PX};

/// Default display duration for informational toast confirmations in milliseconds (`3.3s`).
pub const TOAST_DEFAULT_MS: u32 = 3300;

/// Minimum availability duration for undo action toasts in milliseconds (`8.0s`).
pub const TOAST_UNDO_MS: u32 = 8000;

/// Canonical route identifiers for all 13 error, empty, and skeleton exception views.
pub const EXCEPTION_ROUTES: &[&str] = &[
    "offline",
    "dns",
    "timeout",
    "invalid",
    "blocked",
    "crash",
    "recovery",
    "oom",
    "extension-error",
    "download-error",
    "empty",
    "skeleton",
    "agent-error",
];

const TOAST_HEIGHT: u32 = 42;
const TOAST_BOTTOM_MARGIN: u32 = 20;
const TOAST_SIDE_MARGIN: u32 = 16;
const TOAST_PAD_X: u32 = 14;
const TOAST_ICON_SIZE: f64 = 16.0;
const TOAST_ICON_GAP: u32 = 10;
const TOAST_ACTION_GAP: u32 = 16;
const TOAST_BORDER_PX: f64 = 1.0;

/// Copy, icon, and recovery action metadata for an exception route.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExceptionSpec {
    /// Route identifier matching an entry in [`EXCEPTION_ROUTES`].
    pub id: &'static str,
    /// Primary heading shown in the exception surface.
    pub title: &'static str,
    /// Explanatory body text describing the condition and next step.
    pub body: &'static str,
    /// Label for the primary recovery call-to-action button.
    pub cta_label: &'static str,
    /// Target route activated when the recovery CTA is invoked.
    pub target_route: &'static str,
    /// Chrome vector icon representing the exception state.
    pub icon: ChromeIcon,
}

const EXCEPTION_SPECS: &[ExceptionSpec] = &[
    ExceptionSpec {
        id: "offline",
        title: "You're offline",
        body: "Check your Wi-Fi or cable, then try again.",
        cta_label: "Retry",
        target_route: "reload",
        icon: ChromeIcon::Globe,
    },
    ExceptionSpec {
        id: "dns",
        title: "Address not found",
        body: "Check the spelling of lake.example. The DNS server returned no address.",
        cta_label: "Edit address",
        target_route: "editurl",
        icon: ChromeIcon::Globe,
    },
    ExceptionSpec {
        id: "timeout",
        title: "The page took too long",
        body: "lake.example did not respond within 30 seconds.",
        cta_label: "Retry",
        target_route: "reload",
        icon: ChromeIcon::Reload,
    },
    ExceptionSpec {
        id: "invalid",
        title: "This connection is unsafe",
        body: "The certificate expired yesterday. No data was sent.",
        cta_label: "View details",
        target_route: "cert-warning",
        icon: ChromeIcon::ShieldOutline,
    },
    ExceptionSpec {
        id: "blocked",
        title: "Page blocked",
        body: "This site matches a blocked rule in Personal.",
        cta_label: "Review privacy rules",
        target_route: "privacy",
        icon: ChromeIcon::Shield,
    },
    ExceptionSpec {
        id: "crash",
        title: "This tab stopped responding",
        body: "Your other tabs are still open.",
        cta_label: "Reload tab",
        target_route: "reload",
        icon: ChromeIcon::Reload,
    },
    ExceptionSpec {
        id: "recovery",
        title: "Recover your windows",
        body: "The previous session ended unexpectedly.",
        cta_label: "Review tabs",
        target_route: "restore",
        icon: ChromeIcon::LayoutGrid,
    },
    ExceptionSpec {
        id: "oom",
        title: "This tab ran out of memory",
        body: "Close unused pages or check which tabs are using memory.",
        cta_label: "View processes",
        target_route: "tasks",
        icon: ChromeIcon::Activity,
    },
    ExceptionSpec {
        id: "extension-error",
        title: "Extension stopped",
        body: "Tracker guard failed to start. Review access or disable it.",
        cta_label: "Manage extensions",
        target_route: "extensions",
        icon: ChromeIcon::Puzzle,
    },
    ExceptionSpec {
        id: "download-error",
        title: "Download interrupted",
        body: "Survey.zip · The connection closed at 6.1 MB.",
        cta_label: "Retry download",
        target_route: "download-progress",
        icon: ChromeIcon::Download,
    },
    ExceptionSpec {
        id: "empty",
        title: "Nothing here yet",
        body: "Pages you bookmark will appear in this profile.",
        cta_label: "Open a new tab",
        target_route: "home",
        icon: ChromeIcon::Star,
    },
    ExceptionSpec {
        id: "skeleton",
        title: "Loading pages",
        body: "Fetching the session index.",
        cta_label: "Cancel",
        target_route: "home",
        icon: ChromeIcon::SlidersHorizontal,
    },
    ExceptionSpec {
        id: "agent-error",
        title: "Connection lost",
        body: "Session AX-084 stopped responding. Actions are paused. Check access before reconnecting.",
        cta_label: "Review connection",
        target_route: "connect",
        icon: ChromeIcon::Activity,
    },
];

/// Resolve the [`ExceptionSpec`] for a route ID in [`EXCEPTION_ROUTES`].
///
/// Returns `None` when `id` is not a recognized exception route.
#[must_use]
pub fn exception_spec(id: &str) -> Option<ExceptionSpec> {
    EXCEPTION_SPECS.iter().find(|s| s.id == id).copied()
}

/// Visual and semantic category of a floating toast notification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToastKind {
    /// Transient informational confirmation.
    Info,
    /// Confirmation carrying an undo action with an extended timer.
    Undo,
    /// Background event notification (for example, download completion).
    Notification,
    /// Completed operation confirmation.
    Done,
}

/// Single queued toast message and optional interactive action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToastItem {
    /// Semantic kind of toast notification.
    pub kind: ToastKind,
    /// Concise user-facing toast message.
    pub message: String,
    /// Optional action button label (for example, `"Undo"`).
    pub action_label: Option<String>,
    /// Optional route invoked when the action button is triggered.
    pub action_route: Option<String>,
    /// Remaining visible lifetime in milliseconds.
    pub remaining_ms: u32,
}

/// FIFO queue managing active and pending floating toast notifications.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ToastQueue {
    items: VecDeque<ToastItem>,
}

impl ToastQueue {
    /// Create an empty toast queue.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Enqueue a pre-constructed [`ToastItem`].
    pub fn push(&mut self, item: ToastItem) {
        self.items.push_back(item);
    }

    /// Enqueue an undo toast using [`TOAST_UNDO_MS`] (`8.0s`).
    pub fn push_undo(&mut self, message: impl Into<String>, route: impl Into<String>) {
        self.push(ToastItem {
            kind: ToastKind::Undo,
            message: message.into(),
            action_label: Some("Undo".to_owned()),
            action_route: Some(route.into()),
            remaining_ms: TOAST_UNDO_MS,
        });
    }

    /// Enqueue an informational toast using [`TOAST_DEFAULT_MS`] (`3.3s`).
    pub fn push_info(&mut self, message: impl Into<String>) {
        self.push(ToastItem {
            kind: ToastKind::Info,
            message: message.into(),
            action_label: None,
            action_route: None,
            remaining_ms: TOAST_DEFAULT_MS,
        });
    }

    /// Return the currently visible toast at the front of the queue, if any.
    #[must_use]
    pub fn active(&self) -> Option<&ToastItem> {
        self.items.front()
    }

    /// Advance the active toast countdown by `dt_ms` milliseconds.
    ///
    /// When `paused` is `true` (for example while the toast is hovered or focused),
    /// the countdown does not advance.
    pub fn tick(&mut self, dt_ms: u32, paused: bool) {
        if paused || dt_ms == 0 {
            return;
        }
        let Some(front) = self.items.front_mut() else {
            return;
        };
        front.remaining_ms = front.remaining_ms.saturating_sub(dt_ms);
        if front.remaining_ms == 0 {
            self.items.pop_front();
        }
    }

    /// Immediately dismiss the active toast, promoting the next queued item if present.
    pub fn dismiss(&mut self) {
        self.items.pop_front();
    }
}

fn accent_for_palette(palette: &ChromePalette) -> [u8; 4] {
    if palette.bg[0] < 128 {
        DARK_TOKENS.focus_ring
    } else {
        LIGHT_TOKENS.focus_ring
    }
}

fn toast_rect(viewport: PixelRect, toast: &ToastItem) -> Option<PixelRect> {
    let min_w = TOAST_PAD_X.saturating_mul(2).saturating_add(48);
    let max_w = viewport
        .width
        .saturating_sub(TOAST_SIDE_MARGIN.saturating_mul(2));
    if max_w < min_w || viewport.height < TOAST_HEIGHT.saturating_add(8) {
        return None;
    }

    let msg_w = measure_text_width(&toast.message, 1.0).ceil().max(0.0) as u32;
    let action_w = toast
        .action_label
        .as_deref()
        .map(|label| {
            TOAST_ACTION_GAP.saturating_add(measure_text_width(label, 1.0).ceil().max(0.0) as u32)
        })
        .unwrap_or(0);

    let desired_w = TOAST_PAD_X
        .saturating_mul(2)
        .saturating_add(TOAST_ICON_SIZE as u32)
        .saturating_add(TOAST_ICON_GAP)
        .saturating_add(msg_w)
        .saturating_add(action_w);
    let width = desired_w.clamp(min_w, max_w);
    let x = viewport
        .x
        .saturating_add(viewport.width.saturating_sub(width) / 2);
    let y = viewport
        .y
        .saturating_add(viewport.height)
        .saturating_sub(TOAST_HEIGHT.saturating_add(TOAST_BOTTOM_MARGIN));
    Some(PixelRect {
        x,
        y,
        width,
        height: TOAST_HEIGHT,
    })
}

struct ToastTextArgs {
    x: u32,
    y: u32,
    max_w: u32,
    scale: f32,
    color: [u8; 4],
}

fn draw_toast_text(buf: &mut [u8], phys_w: u32, phys_h: u32, args: ToastTextArgs, text: &str) {
    if args.max_w == 0 || text.is_empty() {
        return;
    }
    let sx = scale_u32(args.x, args.scale);
    let sy = scale_u32(args.y, args.scale);
    let sw = scale_u32(args.max_w, args.scale);
    if !draw_text_vector_rgba_scaled(
        buf, phys_w, phys_h, sx, sy, sw, args.scale, args.color, text,
    ) {
        draw_text_rgba_scaled(
            buf, phys_w, phys_h, sx, sy, sw, args.scale, args.color, text,
        );
    }
}

/// Paint a bottom-center floating toast notification into an RGBA8 frame buffer.
pub(crate) fn paint_toast(
    buf: &mut [u8],
    phys_w: u32,
    phys_h: u32,
    viewport: PixelRect,
    scale: f32,
    toast: &ToastItem,
    palette: &ChromePalette,
) {
    if phys_w == 0 || phys_h == 0 || buf.is_empty() {
        return;
    }
    let Some(card) = toast_rect(viewport, toast) else {
        return;
    };

    let s = clamp_scale_factor(scale);
    let accent = accent_for_palette(palette);
    let radius = f64::from(RADIUS_PANEL_PX);

    let mut painter = VectorPainter::new(phys_w, phys_h);
    painter.set_scale(s);
    painter.draw_shadow_stack(card, radius, 1.0);
    painter.fill_rounded_rect(card, radius, palette.tab_active_bg);
    painter.stroke_rounded_rect(card, radius, TOAST_BORDER_PX, palette.divider);

    let icon_cx = f64::from(card.x.saturating_add(TOAST_PAD_X)) + TOAST_ICON_SIZE * 0.5;
    let icon_cy = f64::from(card.y) + f64::from(card.height) * 0.5;
    draw_icon(
        &mut painter,
        ChromeIcon::Check,
        icon_cx,
        icon_cy,
        TOAST_ICON_SIZE,
        f64::from(ICON_STROKE_PX),
        accent,
    );
    painter.render_into_rgba(buf, phys_w, phys_h);

    let text_y = card
        .y
        .saturating_add(card.height.saturating_sub(GLYPH_H) / 2);
    let msg_x = card
        .x
        .saturating_add(TOAST_PAD_X)
        .saturating_add(TOAST_ICON_SIZE as u32)
        .saturating_add(TOAST_ICON_GAP);
    let right_edge = card
        .x
        .saturating_add(card.width)
        .saturating_sub(TOAST_PAD_X);

    let action_reserve = toast
        .action_label
        .as_deref()
        .map(|label| {
            let aw = (measure_text_width(label, 1.0).ceil().max(0.0) as u32)
                .min(right_edge.saturating_sub(msg_x));
            let ax = right_edge.saturating_sub(aw);
            draw_toast_text(
                buf,
                phys_w,
                phys_h,
                ToastTextArgs {
                    x: ax,
                    y: text_y,
                    max_w: aw,
                    scale: s,
                    color: accent,
                },
                label,
            );
            aw.saturating_add(TOAST_ACTION_GAP)
        })
        .unwrap_or(0);

    let msg_max_w = right_edge
        .saturating_sub(msg_x)
        .saturating_sub(action_reserve);
    draw_toast_text(
        buf,
        phys_w,
        phys_h,
        ToastTextArgs {
            x: msg_x,
            y: text_y,
            max_w: msg_max_w,
            scale: s,
            color: palette.text,
        },
        &toast.message,
    );
}

const EXC_CARD_MAX_W: u32 = 480;
const EXC_CARD_MAX_H: u32 = 280;
const EXC_CARD_PAD_X: u32 = 36;
const EXC_CARD_PAD_Y: u32 = 32;
const EXC_BADGE_SIZE: u32 = 48;
const EXC_ICON_SIZE: f64 = 22.0;
const EXC_BTN_H: u32 = 38;
const EXC_BTN_PAD_X: u32 = 20;
const EXC_BTN_GAP: u32 = 12;
const EXC_PILL_RADIUS: f64 = 999.0;

struct ExceptionCardLayout {
    card: PixelRect,
    badge: PixelRect,
    inner_x: u32,
    inner_w: u32,
    title_y: u32,
    body_y: u32,
    primary_btn: PixelRect,
    secondary_btn: PixelRect,
}

fn compute_exception_layout(
    viewport: PixelRect,
    cta_label: &str,
    secondary_label: &str,
) -> ExceptionCardLayout {
    let card_w = viewport.width.saturating_sub(48).clamp(240, EXC_CARD_MAX_W);
    let card_h = viewport
        .height
        .saturating_sub(48)
        .clamp(200, EXC_CARD_MAX_H);
    let card = PixelRect {
        x: viewport
            .x
            .saturating_add(viewport.width.saturating_sub(card_w) / 2),
        y: viewport
            .y
            .saturating_add(viewport.height.saturating_sub(card_h) / 2),
        width: card_w,
        height: card_h,
    };
    let inner_x = card.x.saturating_add(EXC_CARD_PAD_X);
    let inner_w = card.width.saturating_sub(EXC_CARD_PAD_X.saturating_mul(2));
    let badge = PixelRect {
        x: card
            .x
            .saturating_add(card.width.saturating_sub(EXC_BADGE_SIZE) / 2),
        y: card.y.saturating_add(EXC_CARD_PAD_Y),
        width: EXC_BADGE_SIZE,
        height: EXC_BADGE_SIZE,
    };
    let title_y = badge.y.saturating_add(EXC_BADGE_SIZE).saturating_add(20);
    let body_y = title_y
        .saturating_add(GLYPH_H.saturating_mul(2))
        .saturating_add(14);
    let btn_y = card
        .y
        .saturating_add(card.height)
        .saturating_sub(EXC_CARD_PAD_Y.saturating_add(EXC_BTN_H));
    let primary_w = (measure_text_width(cta_label, 1.0).ceil().max(0.0) as u32)
        .saturating_add(EXC_BTN_PAD_X.saturating_mul(2))
        .clamp(96, inner_w);
    let secondary_w = (measure_text_width(secondary_label, 1.0).ceil().max(0.0) as u32)
        .saturating_add(EXC_BTN_PAD_X.saturating_mul(2))
        .clamp(96, inner_w);
    let total_btn_w = primary_w
        .saturating_add(EXC_BTN_GAP)
        .saturating_add(secondary_w);
    let start_x = card
        .x
        .saturating_add(card.width.saturating_sub(total_btn_w) / 2);
    let primary_btn = PixelRect {
        x: start_x,
        y: btn_y,
        width: primary_w,
        height: EXC_BTN_H,
    };
    let secondary_btn = PixelRect {
        x: start_x
            .saturating_add(primary_w)
            .saturating_add(EXC_BTN_GAP),
        y: btn_y,
        width: secondary_w,
        height: EXC_BTN_H,
    };
    ExceptionCardLayout {
        card,
        badge,
        inner_x,
        inner_w,
        title_y,
        body_y,
        primary_btn,
        secondary_btn,
    }
}

/// Paint a full centered exception page (icon badge, title, detail copy, and primary/secondary
/// action buttons) for any [`ExceptionSpec`] route inside `viewport`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_exception_page(
    buf: &mut [u8],
    phys_w: u32,
    phys_h: u32,
    viewport: PixelRect,
    scale: f32,
    spec: ExceptionSpec,
    palette: &ChromePalette,
    accent: [u8; 4],
) {
    if phys_w == 0 || phys_h == 0 || buf.is_empty() {
        return;
    }
    let secondary_label = "Go back";
    let layout = compute_exception_layout(viewport, spec.cta_label, secondary_label);
    let s = clamp_scale_factor(scale);
    let radius = f64::from(RADIUS_PANEL_PX);

    let mut painter = VectorPainter::new(phys_w, phys_h);
    painter.set_scale(s);
    painter.draw_shadow_stack(layout.card, radius, 0.75);
    painter.fill_rounded_rect(layout.card, radius, palette.tab_active_bg);
    painter.stroke_rounded_rect(layout.card, radius, 1.0, palette.divider);

    let badge_tint = [accent[0], accent[1], accent[2], 36];
    painter.fill_rounded_rect(layout.badge, EXC_PILL_RADIUS, badge_tint);
    painter.stroke_rounded_rect(layout.badge, EXC_PILL_RADIUS, 1.0, accent);
    let icon_cx = f64::from(layout.badge.x) + f64::from(layout.badge.width) * 0.5;
    let icon_cy = f64::from(layout.badge.y) + f64::from(layout.badge.height) * 0.5;
    draw_icon(
        &mut painter,
        spec.icon,
        icon_cx,
        icon_cy,
        EXC_ICON_SIZE,
        f64::from(ICON_STROKE_PX),
        accent,
    );

    painter.fill_rounded_rect(layout.primary_btn, EXC_PILL_RADIUS, accent);
    painter.fill_rounded_rect(layout.secondary_btn, EXC_PILL_RADIUS, palette.omnibox_bg);
    painter.stroke_rounded_rect(layout.secondary_btn, EXC_PILL_RADIUS, 1.0, palette.divider);
    painter.render_into_rgba(buf, phys_w, phys_h);

    let title_args = ToastTextArgs {
        x: layout.inner_x,
        y: layout.title_y,
        max_w: layout.inner_w,
        scale: s,
        color: palette.text,
    };
    draw_text_rgba_scaled(
        buf,
        phys_w,
        phys_h,
        scale_u32(title_args.x, s),
        scale_u32(title_args.y, s),
        scale_u32(title_args.max_w, s),
        2.0 * s,
        title_args.color,
        spec.title,
    );
    draw_toast_text(
        buf,
        phys_w,
        phys_h,
        ToastTextArgs {
            x: layout.inner_x,
            y: layout.body_y,
            max_w: layout.inner_w,
            scale: s,
            color: palette.text_muted,
        },
        spec.body,
    );

    draw_centered_button_label(
        buf,
        phys_w,
        phys_h,
        layout.primary_btn,
        s,
        palette.on_accent,
        spec.cta_label,
    );
    draw_centered_button_label(
        buf,
        phys_w,
        phys_h,
        layout.secondary_btn,
        s,
        palette.text,
        secondary_label,
    );
}

fn draw_centered_button_label(
    buf: &mut [u8],
    phys_w: u32,
    phys_h: u32,
    rect: PixelRect,
    scale: f32,
    color: [u8; 4],
    label: &str,
) {
    let text_w =
        (measure_text_width(label, 1.0).ceil().max(0.0) as u32).min(rect.width.saturating_sub(8));
    let x = rect.x.saturating_add(rect.width.saturating_sub(text_w) / 2);
    let y = rect
        .y
        .saturating_add(rect.height.saturating_sub(GLYPH_H) / 2);
    draw_toast_text(
        buf,
        phys_w,
        phys_h,
        ToastTextArgs {
            x,
            y,
            max_w: text_w,
            scale,
            color,
        },
        label,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tokens::DARK_TOKENS;

    fn test_dark_palette() -> ChromePalette {
        ChromePalette {
            bg: DARK_TOKENS.shell,
            sidebar_bg: DARK_TOKENS.shell,
            omnibox_bg: DARK_TOKENS.panel,
            input_bg: DARK_TOKENS.canvas,
            input_border: DARK_TOKENS.separator,
            raised: DARK_TOKENS.raised,
            tint: DARK_TOKENS.tint,
            on_accent: DARK_TOKENS.on_accent,
            info: DARK_TOKENS.info,
            tab_bg: DARK_TOKENS.shell,
            tab_active_bg: DARK_TOKENS.panel,
            hover_bg: DARK_TOKENS.hover,
            press_bg: DARK_TOKENS.raised,
            divider: DARK_TOKENS.separator,
            text: DARK_TOKENS.ink,
            text_muted: DARK_TOKENS.secondary,
            tls_ok: DARK_TOKENS.success,
            tls_warn: DARK_TOKENS.warning,
            banner_bg: DARK_TOKENS.warning,
            banner_text: DARK_TOKENS.on_accent,
            banner_pill_bg: DARK_TOKENS.panel,
            content_bg: DARK_TOKENS.canvas,
            overlay_bg: DARK_TOKENS.panel,
            overlay_border: DARK_TOKENS.separator,
        }
    }

    #[test]
    fn all_exception_routes_resolve_with_recovery_ctas() {
        assert_eq!(EXCEPTION_ROUTES.len(), 13);
        for &route in EXCEPTION_ROUTES {
            let spec = exception_spec(route);
            assert!(spec.is_some(), "missing ExceptionSpec for route {route}");
            if let Some(s) = spec {
                assert_eq!(s.id, route);
                assert!(!s.title.is_empty());
                assert!(!s.body.is_empty());
                assert!(!s.cta_label.is_empty());
                assert!(!s.target_route.is_empty());
            }
        }
        assert!(exception_spec("nonexistent-route").is_none());
    }

    #[test]
    fn toast_queue_default_info_expires_after_3300ms() {
        let mut queue = ToastQueue::new();
        queue.push_info("Saved");
        assert_eq!(
            queue.active().map(|t| t.remaining_ms),
            Some(TOAST_DEFAULT_MS)
        );
        assert_eq!(queue.active().map(|t| t.kind), Some(ToastKind::Info));

        queue.tick(3299, false);
        assert!(queue.active().is_some());
        assert_eq!(queue.active().map(|t| t.remaining_ms), Some(1));

        queue.tick(1, false);
        assert!(queue.active().is_none());
    }

    #[test]
    fn toast_queue_undo_pauses_and_expires_when_unpaused() {
        let mut queue = ToastQueue::new();
        queue.push_undo("Closed tab", "restore-tab");
        assert_eq!(queue.active().map(|t| t.remaining_ms), Some(TOAST_UNDO_MS));
        assert_eq!(queue.active().map(|t| t.kind), Some(ToastKind::Undo));
        assert_eq!(
            queue.active().and_then(|t| t.action_label.as_deref()),
            Some("Undo")
        );
        assert_eq!(
            queue.active().and_then(|t| t.action_route.as_deref()),
            Some("restore-tab")
        );

        queue.tick(10_000, true);
        assert_eq!(queue.active().map(|t| t.remaining_ms), Some(TOAST_UNDO_MS));

        queue.tick(4000, false);
        assert_eq!(queue.active().map(|t| t.remaining_ms), Some(4000));

        queue.tick(5000, true);
        assert_eq!(queue.active().map(|t| t.remaining_ms), Some(4000));

        queue.tick(4000, false);
        assert!(queue.active().is_none());
    }

    #[test]
    fn toast_queue_dismiss_advances_to_next_item() {
        let mut queue = ToastQueue::new();
        queue.push_info("First");
        queue.push_info("Second");
        queue.dismiss();
        assert_eq!(queue.active().map(|t| t.message.as_str()), Some("Second"));
        queue.dismiss();
        assert!(queue.active().is_none());
    }

    #[test]
    fn paint_toast_renders_nonzero_pixels() {
        let width = 480u32;
        let height = 240u32;
        let mut buf = vec![0u8; (width * height * 4) as usize];
        let viewport = PixelRect {
            x: 0,
            y: 0,
            width,
            height,
        };
        let toast = ToastItem {
            kind: ToastKind::Undo,
            message: "Closed tab".to_owned(),
            action_label: Some("Undo".to_owned()),
            action_route: Some("restore".to_owned()),
            remaining_ms: TOAST_UNDO_MS,
        };
        let palette = test_dark_palette();

        paint_toast(&mut buf, width, height, viewport, 1.0, &toast, &palette);

        let nonzero_alpha = buf.as_chunks::<4>().0.iter().filter(|px| px[3] > 0).count();
        assert!(
            nonzero_alpha > 0,
            "expected paint_toast to write visible pixels"
        );
    }
}
