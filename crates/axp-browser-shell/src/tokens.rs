//! Browsr design system tokens (`Tokens.json` palette, layout metrics, and profile presets).

use crate::model::{ProfileMeta, ThemeMode};

/// Expanded vertical sidebar width in logical pixels.
pub const SIDEBAR_EXPANDED_WIDTH: u32 = 260;

/// Compact vertical sidebar rail width in logical pixels.
pub const SIDEBAR_COMPACT_WIDTH: u32 = 68;

/// Top toolbar height in logical pixels.
pub const TOOLBAR_HEIGHT: u32 = 60;

/// Horizontal tab strip height in logical pixels.
pub const TAB_STRIP_HEIGHT: u32 = 43;

/// Mobile toolbar height in logical pixels.
pub const PHONE_TOOLBAR_HEIGHT: u32 = 126;

/// Maximum profile rows rendered simultaneously inside the top-bar switcher popover.
pub const MAX_VISIBLE_PROFILE_ROWS: usize = 8;

/// Rounded corner radius for active and hovered tab cards in logical pixels.
pub const TAB_RADIUS_PX: f32 = 11.0;

/// Rounded corner radius for the top-bar omnibox input pill in logical pixels.
pub const OMNIBOX_RADIUS_PX: f32 = 12.0;

/// Rounded corner radius for the content canvas frame in logical pixels.
pub const CANVAS_RADIUS_PX: f32 = 14.0;

/// Rounded corner radius for floating popovers and modal panels in logical pixels.
pub const POPOVER_RADIUS_PX: f32 = 23.0;

/// Rounded corner radius for profile cards and switcher rows in logical pixels.
pub const PROFILE_CARD_RADIUS_PX: f32 = 14.0;

/// Rounded corner radius for takeover banner cards and pills in logical pixels.
pub const BANNER_RADIUS_PX: f32 = 12.0;

/// Duration of press feedback transitions in milliseconds.
pub const MOTION_PRESS_MS: f32 = 80.0;

/// Duration of menu, popover, and omnibox focus transitions in milliseconds.
pub const MOTION_MENU_MS: f32 = 150.0;

/// Duration of profile switch transitions in milliseconds.
pub const MOTION_PROFILE_MS: f32 = 180.0;

/// Duration of sidebar and sheet slide transitions in milliseconds.
pub const MOTION_SHEET_MS: f32 = 240.0;

/// Evaluate the standard Browsr cubic-bezier `(0.2, 0.8, 0.2, 1.0)` easing curve.
///
/// Inputs outside `[0.0, 1.0]` are clamped. Non-finite inputs return `0.0`.
#[must_use]
pub fn ease_standard(t: f32) -> f32 {
    if !t.is_finite() || t <= 0.0 {
        return 0.0;
    }
    if t >= 1.0 {
        return 1.0;
    }
    // Control points: P0=(0, 0), P1=(0.2, 0.8), P2=(0.2, 1.0), P3=(1, 1).
    let (x1, y1, x2, y2) = (0.2_f32, 0.8_f32, 0.2_f32, 1.0_f32);
    let mut lo = 0.0_f32;
    let mut hi = 1.0_f32;
    let mut u = t;
    for _ in 0..10 {
        let x = cubic_bezier_component(u, x1, x2);
        let dx = cubic_bezier_derivative(u, x1, x2);
        let err = x - t;
        if err.abs() < 1e-5 {
            break;
        }
        if err < 0.0 {
            lo = u;
        } else {
            hi = u;
        }
        if dx.abs() > 1e-5 {
            let next = u - err / dx;
            u = if next > lo && next < hi {
                next
            } else {
                0.5 * (lo + hi)
            };
        } else {
            u = 0.5 * (lo + hi);
        }
    }
    cubic_bezier_component(u, y1, y2).clamp(0.0, 1.0)
}

fn cubic_bezier_component(u: f32, p1: f32, p2: f32) -> f32 {
    let inv = 1.0 - u;
    3.0 * inv * inv * u * p1 + 3.0 * inv * u * u * p2 + u * u * u
}

fn cubic_bezier_derivative(u: f32, p1: f32, p2: f32) -> f32 {
    let inv = 1.0 - u;
    3.0 * inv * inv * p1 + 6.0 * inv * u * (p2 - p1) + 3.0 * u * u * (1.0 - p2)
}

/// Semantic RGBA8 color roles from the Browsr `Tokens.json` palette.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThemeTokens {
    /// Outer shell and sidebar background.
    pub shell: [u8; 4],
    /// Elevated panel, toolbar, popover, and active surface background.
    pub panel: [u8; 4],
    /// Primary foreground ink color.
    pub ink: [u8; 4],
    /// Secondary muted text and icon color.
    pub secondary: [u8; 4],
    /// Hairline separator and border color.
    pub separator: [u8; 4],
    /// Subtle hover and selected row background.
    pub hover: [u8; 4],
    /// Content canvas and input field background.
    pub canvas: [u8; 4],
    /// Translucent elevated surface background for floating cards and popovers.
    pub surface_elevated: [u8; 4],
    /// Subtle hairline border and divider stroke.
    pub border_hairline: [u8; 4],
    /// Top-edge inner specular highlight for elevated chrome surfaces.
    pub inner_highlight: [u8; 4],
    /// High-contrast keyboard focus ring accent color.
    pub focus_ring: [u8; 4],
    /// Low-opacity accent tint used for subtle selected and focus fills.
    pub accent_subtle: [u8; 4],
    /// Backdrop scrim drawn behind modal dialogs and sheets.
    pub scrim: [u8; 4],
    /// Semantic error and destructive action foreground color.
    pub danger: [u8; 4],
    /// Semantic warning foreground color.
    pub warning: [u8; 4],
    /// Semantic success foreground color.
    pub success: [u8; 4],
}

/// Exact light theme tokens from `Tokens.json`.
pub const LIGHT_TOKENS: ThemeTokens = ThemeTokens {
    shell: [0xea, 0xf0, 0xf1, 0xff],
    panel: [0xff, 0xff, 0xff, 0xff],
    ink: [0x14, 0x2c, 0x32, 0xff],
    secondary: [0x49, 0x61, 0x69, 0xff],
    separator: [0xd2, 0xdd, 0xdf, 0xff],
    hover: [0xda, 0xe5, 0xe7, 0xff],
    canvas: [0xfb, 0xfc, 0xfc, 0xff],
    surface_elevated: [0xff, 0xff, 0xff, 0xf0],
    border_hairline: [0x14, 0x2c, 0x32, 0x1a],
    inner_highlight: [0xff, 0xff, 0xff, 0xbf],
    focus_ring: [0x0f, 0x6b, 0x75, 0xff],
    accent_subtle: [0x0f, 0x6b, 0x75, 0x1f],
    scrim: [0x0f, 0x17, 0x1c, 0x2e],
    danger: [0xc4, 0x2b, 0x1c, 0xff],
    warning: [0x9a, 0x67, 0x00, 0xff],
    success: [0x1a, 0x7f, 0x37, 0xff],
};

/// Exact dark theme tokens from `Tokens.json`.
pub const DARK_TOKENS: ThemeTokens = ThemeTokens {
    shell: [0x15, 0x1b, 0x21, 0xff],
    panel: [0x25, 0x2d, 0x34, 0xff],
    ink: [0xf2, 0xf5, 0xf6, 0xff],
    secondary: [0xac, 0xbe, 0xc8, 0xff],
    separator: [0x35, 0x42, 0x4c, 0xff],
    hover: [0x2a, 0x35, 0x3e, 0xff],
    canvas: [0x1b, 0x23, 0x2a, 0xff],
    surface_elevated: [0x1e, 0x26, 0x2d, 0xf0],
    border_hairline: [0xf2, 0xf5, 0xf6, 0x18],
    inner_highlight: [0xff, 0xff, 0xff, 0x12],
    focus_ring: [0x4f, 0xd1, 0xde, 0xff],
    accent_subtle: [0x4f, 0xd1, 0xde, 0x24],
    scrim: [0x00, 0x00, 0x00, 0x52],
    danger: [0xff, 0x7b, 0x72, 0xff],
    warning: [0xe3, 0xb3, 0x41, 0xff],
    success: [0x3f, 0xb9, 0x50, 0xff],
};

/// Resolve a [`ThemeMode`] preference against the OS dark-mode flag.
///
/// Always returns either [`ThemeMode::Dark`] or [`ThemeMode::Light`], never [`ThemeMode::System`].
#[must_use]
pub fn resolve_theme_mode(pref: ThemeMode, system_dark: bool) -> ThemeMode {
    match pref {
        ThemeMode::Light => ThemeMode::Light,
        ThemeMode::Dark => ThemeMode::Dark,
        ThemeMode::System => {
            if system_dark {
                ThemeMode::Dark
            } else {
                ThemeMode::Light
            }
        }
    }
}

/// Resolve the semantic [`ThemeTokens`] palette for a [`ThemeMode`].
#[must_use]
pub fn tokens_for_theme(theme: ThemeMode) -> ThemeTokens {
    match theme {
        ThemeMode::Light => LIGHT_TOKENS,
        ThemeMode::Dark | ThemeMode::System => DARK_TOKENS,
    }
}

fn srgb_to_linear(channel: f64) -> f64 {
    if channel <= 0.04045 {
        channel / 12.92
    } else {
        ((channel + 0.055) / 1.055).powf(2.4)
    }
}

fn relative_luminance(rgb: [f64; 3]) -> f64 {
    0.2126 * srgb_to_linear(rgb[0])
        + 0.7152 * srgb_to_linear(rgb[1])
        + 0.0722 * srgb_to_linear(rgb[2])
}

/// Compute the WCAG 2.1 contrast ratio between foreground `fg` and opaque background `bg`.
///
/// When `fg[3] < 255`, `fg` is alpha-composited over `bg` in sRGB before luminance is computed.
#[must_use]
pub fn wcag_contrast_ratio(fg: [u8; 4], bg: [u8; 4]) -> f64 {
    let bg_rgb = [
        f64::from(bg[0]) / 255.0,
        f64::from(bg[1]) / 255.0,
        f64::from(bg[2]) / 255.0,
    ];
    let fg_rgb = if fg[3] < 255 {
        let a = f64::from(fg[3]) / 255.0;
        let inv = 1.0 - a;
        [
            (f64::from(fg[0]) / 255.0) * a + bg_rgb[0] * inv,
            (f64::from(fg[1]) / 255.0) * a + bg_rgb[1] * inv,
            (f64::from(fg[2]) / 255.0) * a + bg_rgb[2] * inv,
        ]
    } else {
        [
            f64::from(fg[0]) / 255.0,
            f64::from(fg[1]) / 255.0,
            f64::from(fg[2]) / 255.0,
        ]
    };
    let l1 = relative_luminance(fg_rgb);
    let l2 = relative_luminance(bg_rgb);
    let (lighter, darker) = if l1 >= l2 { (l1, l2) } else { (l2, l1) };
    (lighter + 0.05) / (darker + 0.05)
}

/// Derive 1-2 uppercase initials from a profile display name.
#[must_use]
pub fn derive_initials(name: &str) -> String {
    let mut initials = String::new();
    for word in name.split_whitespace().take(2) {
        if let Some(ch) = word.chars().next() {
            for upper in ch.to_uppercase() {
                initials.push(upper);
            }
        }
    }
    if initials.is_empty() {
        initials.push('P');
    }
    initials
}

/// Derive a soft tint RGB color from an accent RGB color.
#[must_use]
pub fn derive_tint_rgb(accent: [u8; 3]) -> [u8; 3] {
    let mix = |channel: u8| -> u8 {
        let blended = u16::from(channel) / 5 + 204;
        blended.min(255) as u8
    };
    [mix(accent[0]), mix(accent[1]), mix(accent[2])]
}

/// Build a [`ProfileMeta`] matching one of the four `Tokens.json` identity presets.
///
/// Recognized names (case-insensitive): `"personal"`, `"ml rust"`, `"biz impulse"`, `"guest"`.
#[must_use]
pub fn profile_preset(name: &str) -> Option<ProfileMeta> {
    match name.trim().to_ascii_lowercase().as_str() {
        "personal" => Some(ProfileMeta::preset(
            "personal",
            "Personal",
            "FS",
            [0x08, 0x69, 0x5f],
            [0xd3, 0xf1, 0xe5],
            false,
        )),
        "ml rust" | "ml-rust" => Some(ProfileMeta::preset(
            "ml-rust",
            "ML Rust",
            "MR",
            [0x36, 0x56, 0xc6],
            [0xe0, 0xe6, 0xff],
            false,
        )),
        "biz impulse" | "biz-impulse" => Some(ProfileMeta::preset(
            "biz-impulse",
            "Biz Impulse",
            "BI",
            [0x99, 0x42, 0x25],
            [0xff, 0xe2, 0xcb],
            false,
        )),
        "guest" => Some(ProfileMeta::preset(
            "guest",
            "Guest",
            "G",
            [0x6c, 0x53, 0x76],
            [0xef, 0xde, 0xfb],
            true,
        )),
        _ => None,
    }
}

/// State of the searchable, scrollable top-bar profile switcher popover.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ProfileSwitcherState {
    /// Whether the profile switcher dropdown is open.
    pub open: bool,
    /// Case-insensitive substring query filtering profiles by name or ID.
    pub query: String,
    /// Zero-based index of the first visible profile row.
    pub scroll_offset: usize,
}

#[cfg(test)]
mod tests {
    use super::{DARK_TOKENS, LIGHT_TOKENS, ThemeTokens, wcag_contrast_ratio};

    fn assert_palette_contrast(label: &str, tokens: ThemeTokens) {
        let ink_65 = [tokens.ink[0], tokens.ink[1], tokens.ink[2], 166];
        let cases = [
            ("ink vs canvas", tokens.ink, tokens.canvas, 7.0),
            ("ink vs panel", tokens.ink, tokens.panel, 7.0),
            ("secondary vs panel", tokens.secondary, tokens.panel, 4.5),
            ("secondary vs shell", tokens.secondary, tokens.shell, 4.5),
            ("ink@65% vs panel", ink_65, tokens.panel, 4.5),
            ("focus_ring vs panel", tokens.focus_ring, tokens.panel, 3.0),
            ("danger vs panel", tokens.danger, tokens.panel, 4.5),
            ("warning vs panel", tokens.warning, tokens.panel, 4.5),
            ("success vs panel", tokens.success, tokens.panel, 4.5),
        ];
        for (name, fg, bg, min_ratio) in cases {
            let ratio = wcag_contrast_ratio(fg, bg);
            assert!(
                ratio >= min_ratio,
                "{label}: {name} contrast {ratio:.2} < {min_ratio:.1}"
            );
        }
    }

    #[test]
    fn light_tokens_meet_wcag_contrast_thresholds() {
        assert_palette_contrast("LIGHT_TOKENS", LIGHT_TOKENS);
    }

    #[test]
    fn dark_tokens_meet_wcag_contrast_thresholds() {
        assert_palette_contrast("DARK_TOKENS", DARK_TOKENS);
    }

    #[test]
    fn resolve_theme_mode_maps_all_variants() {
        use super::{ThemeMode, resolve_theme_mode};
        assert_eq!(resolve_theme_mode(ThemeMode::Light, true), ThemeMode::Light);
        assert_eq!(
            resolve_theme_mode(ThemeMode::Light, false),
            ThemeMode::Light
        );
        assert_eq!(resolve_theme_mode(ThemeMode::Dark, true), ThemeMode::Dark);
        assert_eq!(resolve_theme_mode(ThemeMode::Dark, false), ThemeMode::Dark);
        assert_eq!(resolve_theme_mode(ThemeMode::System, true), ThemeMode::Dark);
        assert_eq!(
            resolve_theme_mode(ThemeMode::System, false),
            ThemeMode::Light
        );
    }
}
