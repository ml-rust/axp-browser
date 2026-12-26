//! Exception surface specifications, toast notification queue, and floating toast painter.

use std::collections::VecDeque;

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

/// Default display duration for informational toast confirmations in milliseconds (`3.3s`).
pub const TOAST_DEFAULT_MS: u32 = 3300;

/// Minimum availability duration for undo action toasts in milliseconds (`8.0s`).
pub const TOAST_UNDO_MS: u32 = 8000;

/// Canonical route identifiers for all 16 error, empty, skeleton, and status exception views.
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
    "toast",
    "notification",
    "done",
];

const TOAST_HEIGHT: u32 = 44;
const TOAST_BOTTOM_MARGIN: u32 = 25;
const TOAST_SIDE_MARGIN: u32 = 16;
const TOAST_PAD_X: u32 = 16;
const TOAST_ICON_SIZE: f64 = 16.0;
const TOAST_ICON_GAP: u32 = 10;
const TOAST_ACTION_GAP: u32 = 16;
const TOAST_BORDER_PX: f64 = 1.0;
const TOAST_FONT_PX: f32 = 13.0;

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
    pub icon: UiIcon,
}

const EXCEPTION_SPECS: &[ExceptionSpec] = &[
    ExceptionSpec {
        id: "offline",
        title: "You're offline",
        body: "Check your Wi-Fi or cable, then try again.",
        cta_label: "Retry",
        target_route: "reload",
        icon: UiIcon::WifiOff,
    },
    ExceptionSpec {
        id: "dns",
        title: "Address not found",
        body: "Check the spelling of the address. The DNS server returned no match.",
        cta_label: "Edit address",
        target_route: "editurl",
        icon: UiIcon::Globe,
    },
    ExceptionSpec {
        id: "timeout",
        title: "The page took too long",
        body: "The site did not respond within 30 seconds.",
        cta_label: "Retry",
        target_route: "reload",
        icon: UiIcon::Reload,
    },
    ExceptionSpec {
        id: "invalid",
        title: "This connection is unsafe",
        body: "The site's security certificate is not valid. No data was sent.",
        cta_label: "View details",
        target_route: "cert-warning",
        icon: UiIcon::ShieldOutline,
    },
    ExceptionSpec {
        id: "blocked",
        title: "Page blocked",
        body: "This site matches a blocked rule in the current profile.",
        cta_label: "Review privacy rules",
        target_route: "privacy",
        icon: UiIcon::Shield,
    },
    ExceptionSpec {
        id: "crash",
        title: "This tab stopped responding",
        body: "Your other tabs are still open.",
        cta_label: "Reload tab",
        target_route: "reload",
        icon: UiIcon::Reload,
    },
    ExceptionSpec {
        id: "recovery",
        title: "Recover your windows",
        body: "The previous session ended unexpectedly.",
        cta_label: "Review tabs",
        target_route: "restore",
        icon: UiIcon::LayoutGrid,
    },
    ExceptionSpec {
        id: "oom",
        title: "This tab ran out of memory",
        body: "Close unused pages or check which tabs are using memory.",
        cta_label: "View processes",
        target_route: "tasks",
        icon: UiIcon::Activity,
    },
    ExceptionSpec {
        id: "extension-error",
        title: "Extension stopped",
        body: "An extension failed to start. Review access or disable it.",
        cta_label: "Manage extensions",
        target_route: "extensions",
        icon: UiIcon::Puzzle,
    },
    ExceptionSpec {
        id: "download-error",
        title: "Download interrupted",
        body: "The connection closed before the file finished downloading.",
        cta_label: "Retry download",
        target_route: "downloads",
        icon: UiIcon::Download,
    },
    ExceptionSpec {
        id: "empty",
        title: "Nothing here yet",
        body: "Items you save will appear in this profile.",
        cta_label: "Open a new tab",
        target_route: "home",
        icon: UiIcon::Star,
    },
    ExceptionSpec {
        id: "skeleton",
        title: "Loading pages",
        body: "Fetching the session index.",
        cta_label: "Cancel",
        target_route: "home",
        icon: UiIcon::SlidersHorizontal,
    },
    ExceptionSpec {
        id: "agent-error",
        title: "Connection lost",
        body: "The agent session stopped responding. Actions are paused until you reconnect.",
        cta_label: "Review connection",
        target_route: "connections",
        icon: UiIcon::Activity,
    },
    ExceptionSpec {
        id: "toast",
        title: "Action noted",
        body: "Your recent change has been recorded.",
        cta_label: "Back to home",
        target_route: "home",
        icon: UiIcon::Info,
    },
    ExceptionSpec {
        id: "notification",
        title: "Notifications",
        body: "Background events and completed tasks appear here.",
        cta_label: "Back to home",
        target_route: "home",
        icon: UiIcon::Activity,
    },
    ExceptionSpec {
        id: "done",
        title: "Done",
        body: "The requested operation completed.",
        cta_label: "Back to home",
        target_route: "home",
        icon: UiIcon::Check,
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

fn accent_for_palette(palette: &ShellPalette) -> [u8; 4] {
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

    let msg_w = measure_text_styled(TOAST_FONT_PX, UiFont::Medium, &toast.message);
    let action_w = toast
        .action_label
        .as_deref()
        .map(|label| {
            TOAST_ACTION_GAP.saturating_add(measure_text_styled(
                TOAST_FONT_PX,
                UiFont::SemiBold,
                label,
            ))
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

fn draw_toast_styled(
    buf: &mut [u8],
    phys_w: u32,
    phys_h: u32,
    args: ToastTextArgs,
    font_px: f32,
    font: UiFont,
    text: &str,
) {
    if args.max_w == 0 || text.is_empty() {
        return;
    }
    draw_text_styled(
        buf,
        phys_w,
        phys_h,
        scale_u32(args.x, args.scale),
        scale_u32(args.y, args.scale),
        scale_u32(args.max_w, args.scale),
        font_px * args.scale,
        font,
        args.color,
        text,
    );
}

/// Paint a bottom-center floating toast notification into an RGBA8 frame buffer.
pub(crate) fn paint_toast(
    buf: &mut [u8],
    phys_w: u32,
    phys_h: u32,
    viewport: PixelRect,
    scale: f32,
    toast: &ToastItem,
    palette: &ShellPalette,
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
    let toast_icon = match toast.kind {
        ToastKind::Info => UiIcon::Info,
        ToastKind::Undo => UiIcon::RotateCcw,
        ToastKind::Notification => UiIcon::Activity,
        ToastKind::Done => UiIcon::Check,
    };
    draw_icon(
        &mut painter,
        toast_icon,
        icon_cx,
        icon_cy,
        TOAST_ICON_SIZE,
        f64::from(ICON_STROKE_PX),
        accent,
    );
    painter.render_into_rgba(buf, phys_w, phys_h);

    let card_y_phys = scale_u32(card.y, s);
    let card_h_phys = scale_u32(card.height, s);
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
            let aw = measure_text_styled(TOAST_FONT_PX, UiFont::SemiBold, label)
                .min(right_edge.saturating_sub(msg_x));
            let ax = right_edge.saturating_sub(aw);
            let ay = vertical_center_text_y(
                card_y_phys,
                card_h_phys,
                TOAST_FONT_PX * s,
                UiFont::SemiBold,
            );
            draw_text_styled(
                buf,
                phys_w,
                phys_h,
                scale_u32(ax, s),
                ay,
                scale_u32(aw.saturating_add(4), s),
                TOAST_FONT_PX * s,
                UiFont::SemiBold,
                accent,
                label,
            );
            aw.saturating_add(TOAST_ACTION_GAP)
        })
        .unwrap_or(0);

    let msg_max_w = right_edge
        .saturating_sub(msg_x)
        .saturating_sub(action_reserve);
    if msg_max_w > 0 && !toast.message.is_empty() {
        let msg_y =
            vertical_center_text_y(card_y_phys, card_h_phys, TOAST_FONT_PX * s, UiFont::Regular);
        draw_text_styled(
            buf,
            phys_w,
            phys_h,
            scale_u32(msg_x, s),
            msg_y,
            scale_u32(msg_max_w, s),
            TOAST_FONT_PX * s,
            UiFont::Regular,
            palette.text,
            &toast.message,
        );
    }
}

const EXC_STACK_MAX_W: u32 = 520;
const EXC_BADGE_SIZE: u32 = 44;
const EXC_ICON_SIZE: f64 = 22.0;
const EXC_TITLE_FONT_PX: f32 = 26.0;
const EXC_BODY_FONT_PX: f32 = 14.0;
const EXC_BTN_FONT_PX: f32 = 13.5;
const EXC_BTN_H: u32 = 38;
const EXC_BTN_PAD_X: u32 = 20;
const EXC_BTN_GAP: u32 = 12;
const EXC_BADGE_RADIUS: f64 = 12.0;

pub(crate) struct ExceptionStackLayout {
    badge: PixelRect,
    pub(crate) inner_x: u32,
    pub(crate) inner_w: u32,
    pub(crate) title_y: u32,
    pub(crate) body_y: u32,
    pub(crate) primary_btn: PixelRect,
    pub(crate) secondary_btn: PixelRect,
}

fn semantic_exception_color(id: &str, palette: &ShellPalette, accent: [u8; 4]) -> [u8; 4] {
    let luma = 0.2126 * f32::from(palette.bg[0])
        + 0.7152 * f32::from(palette.bg[1])
        + 0.0722 * f32::from(palette.bg[2]);
    let tokens = if luma < 128.0 {
        &DARK_TOKENS
    } else {
        &LIGHT_TOKENS
    };
    match id {
        "offline" | "timeout" | "blocked" | "recovery" | "download-error" => tokens.warning,
        "crash" | "oom" | "invalid" | "extension-error" | "agent-error" | "dns" => tokens.danger,
        _ => accent,
    }
}

pub(crate) fn compute_exception_layout(
    viewport: PixelRect,
    cta_label: &str,
    secondary_label: &str,
    scale: f32,
) -> ExceptionStackLayout {
    let s = clamp_scale_factor(scale);
    let inner_w = viewport
        .width
        .saturating_sub(56)
        .clamp(220, EXC_STACK_MAX_W);
    let inner_x = viewport
        .x
        .saturating_add(viewport.width.saturating_sub(inner_w) / 2);
    let stack_h = EXC_BADGE_SIZE
        .saturating_add(20)
        .saturating_add(34)
        .saturating_add(12)
        .saturating_add(24)
        .saturating_add(26)
        .saturating_add(EXC_BTN_H);
    let top_y = viewport
        .y
        .saturating_add(viewport.height.saturating_sub(stack_h) / 2);
    let badge = PixelRect {
        x: inner_x,
        y: top_y,
        width: EXC_BADGE_SIZE,
        height: EXC_BADGE_SIZE,
    };
    let title_y = badge.y.saturating_add(EXC_BADGE_SIZE).saturating_add(20);
    let body_y = title_y.saturating_add(34).saturating_add(10);
    let btn_y = body_y.saturating_add(24).saturating_add(26);
    let p_px = (measure_text_styled(EXC_BTN_FONT_PX * s, UiFont::SemiBold, cta_label) as f32 / s)
        .ceil() as u32;
    let s_px = (measure_text_styled(EXC_BTN_FONT_PX * s, UiFont::Regular, secondary_label) as f32
        / s)
        .ceil() as u32;
    let primary_w = p_px
        .saturating_add(EXC_BTN_PAD_X.saturating_mul(2))
        .clamp(96, inner_w);
    let secondary_w = s_px
        .saturating_add(EXC_BTN_PAD_X.saturating_mul(2))
        .clamp(96, inner_w);
    let primary_btn = PixelRect {
        x: inner_x,
        y: btn_y,
        width: primary_w,
        height: EXC_BTN_H,
    };
    let secondary_btn = PixelRect {
        x: inner_x
            .saturating_add(primary_w)
            .saturating_add(EXC_BTN_GAP),
        y: btn_y,
        width: secondary_w,
        height: EXC_BTN_H,
    };
    ExceptionStackLayout {
        badge,
        inner_x,
        inner_w,
        title_y,
        body_y,
        primary_btn,
        secondary_btn,
    }
}

/// Paint a borderless left-aligned exception page (tinted semantic icon badge, `26px Bold`
/// title, `14px Regular` muted subtitle, and `10px`-radius primary/secondary action buttons)
/// for any [`ExceptionSpec`] route inside `viewport`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_exception_page(
    buf: &mut [u8],
    phys_w: u32,
    phys_h: u32,
    viewport: PixelRect,
    scale: f32,
    spec: ExceptionSpec,
    palette: &ShellPalette,
    accent: [u8; 4],
) {
    if phys_w == 0 || phys_h == 0 || buf.is_empty() {
        return;
    }
    let secondary_label = "Go back";
    let s = clamp_scale_factor(scale);
    let layout = compute_exception_layout(viewport, spec.cta_label, secondary_label, s);
    let btn_radius = f64::from(RADIUS_CONTROL_PX);
    let sem_color = semantic_exception_color(spec.id, palette, accent);

    let mut painter = VectorPainter::new(phys_w, phys_h);
    painter.set_scale(s);

    let icon_cx = f64::from(layout.badge.x) + f64::from(layout.badge.width) * 0.5;
    let icon_cy = f64::from(layout.badge.y) + f64::from(layout.badge.height) * 0.5;
    if spec.id == "offline" {
        draw_icon(
            &mut painter,
            UiIcon::WifiOff,
            icon_cx,
            icon_cy,
            f64::from(EXC_BADGE_SIZE),
            f64::from(ICON_STROKE_PX),
            sem_color,
        );
    } else {
        let badge_tint = [sem_color[0], sem_color[1], sem_color[2], 32];
        painter.fill_rounded_rect(layout.badge, EXC_BADGE_RADIUS, badge_tint);
        draw_icon(
            &mut painter,
            spec.icon,
            icon_cx,
            icon_cy,
            EXC_ICON_SIZE,
            f64::from(ICON_STROKE_PX),
            sem_color,
        );
    }

    painter.fill_rounded_rect(layout.primary_btn, btn_radius, accent);
    painter.stroke_rounded_rect(layout.secondary_btn, btn_radius, 1.0, palette.divider);
    painter.render_into_rgba(buf, phys_w, phys_h);

    draw_toast_styled(
        buf,
        phys_w,
        phys_h,
        ToastTextArgs {
            x: layout.inner_x,
            y: layout.title_y,
            max_w: layout.inner_w,
            scale: s,
            color: palette.text,
        },
        EXC_TITLE_FONT_PX,
        UiFont::Bold,
        spec.title,
    );
    draw_toast_styled(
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
        EXC_BODY_FONT_PX,
        UiFont::Regular,
        spec.body,
    );

    draw_centered_button_label(
        buf,
        phys_w,
        phys_h,
        layout.primary_btn,
        s,
        palette.on_accent,
        UiFont::SemiBold,
        spec.cta_label,
    );
    draw_centered_button_label(
        buf,
        phys_w,
        phys_h,
        layout.secondary_btn,
        s,
        palette.text,
        UiFont::Regular,
        secondary_label,
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_centered_button_label(
    buf: &mut [u8],
    phys_w: u32,
    phys_h: u32,
    rect: PixelRect,
    scale: f32,
    color: [u8; 4],
    font: UiFont,
    label: &str,
) {
    let text_w = measure_text_styled(EXC_BTN_FONT_PX * scale, font, label);
    let rect_x = scale_u32(rect.x, scale);
    let rect_w = scale_u32(rect.width, scale);
    let tx = rect_x.saturating_add(rect_w.saturating_sub(text_w) / 2);
    let ty = vertical_center_text_y(
        scale_u32(rect.y, scale),
        scale_u32(rect.height, scale),
        EXC_BTN_FONT_PX * scale,
        font,
    );
    draw_text_styled(
        buf,
        phys_w,
        phys_h,
        tx,
        ty,
        rect_w,
        EXC_BTN_FONT_PX * scale,
        font,
        color,
        label,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tokens::DARK_TOKENS;

    fn test_dark_palette() -> ShellPalette {
        ShellPalette {
            bg: DARK_TOKENS.shell,
            sidebar_bg: DARK_TOKENS.shell,
            sidebar_top: DARK_TOKENS.shell,
            omnibox_bg: DARK_TOKENS.panel,
            panel: DARK_TOKENS.panel,
            input_bg: DARK_TOKENS.canvas,
            input_border: DARK_TOKENS.separator,
            raised: DARK_TOKENS.raised,
            tint: DARK_TOKENS.tint,
            on_accent: DARK_TOKENS.on_accent,
            info: DARK_TOKENS.info,
            tab_active_bg: DARK_TOKENS.panel,
            hover_bg: DARK_TOKENS.hover,
            press_bg: DARK_TOKENS.raised,
            divider: DARK_TOKENS.separator,
            border_hairline: DARK_TOKENS.separator,
            text: DARK_TOKENS.ink,
            text_muted: DARK_TOKENS.secondary,
            tls_ok: DARK_TOKENS.success,
            tls_warn: DARK_TOKENS.warning,
            banner_bg: DARK_TOKENS.warning,
            banner_text: DARK_TOKENS.on_accent,
            content_bg: DARK_TOKENS.canvas,
            overlay_bg: DARK_TOKENS.panel,
            overlay_border: DARK_TOKENS.separator,
        }
    }

    #[test]
    fn all_exception_routes_resolve_with_recovery_ctas() {
        assert_eq!(EXCEPTION_ROUTES.len(), 16);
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
