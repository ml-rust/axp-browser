//! Browsr design system tokens (`Tokens.json` palette, layout metrics, and profile presets).

use crate::model::{ProfileMeta, ThemeMode};

/// Expanded vertical sidebar width in logical pixels.
pub const SIDEBAR_EXPANDED_WIDTH: u32 = 232;

/// Compact vertical sidebar rail width in logical pixels.
pub const SIDEBAR_COMPACT_WIDTH: u32 = 60;

/// Top toolbar height in logical pixels.
pub const TOOLBAR_HEIGHT: u32 = 56;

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

/// Small corner radius for badges, chips, and compact rows (`tokens.json` `radius.small`).
pub const RADIUS_SMALL_PX: f32 = 8.0;

/// Standard corner radius for buttons and input controls (`tokens.json` `radius.control`).
pub const RADIUS_CONTROL_PX: f32 = 10.0;

/// Rounded corner radius for the content canvas frame in logical pixels.
pub const CANVAS_RADIUS_PX: f32 = 13.0;

/// Panel and overlay corner radius (`tokens.json` `radius.panel`).
pub const RADIUS_PANEL_PX: f32 = 16.0;

/// Outer window corner radius (`tokens.json` `radius.window`).
pub const RADIUS_WINDOW_PX: f32 = 22.0;

/// Default chrome icon stroke width (`tokens.json` `stroke.icon`).
pub const ICON_STROKE_PX: f32 = 1.8;

/// Rounded corner radius for floating popovers and modal panels in logical pixels.
pub const POPOVER_RADIUS_PX: f32 = 23.0;

/// Rounded corner radius for profile cards and switcher rows in logical pixels.
pub const PROFILE_CARD_RADIUS_PX: f32 = 14.0;

/// Rounded corner radius for takeover banner cards and pills in logical pixels.
pub const BANNER_RADIUS_PX: f32 = 12.0;

/// Duration of hover transitions in milliseconds (`tokens.json` `motionMs.hover`).
pub const MOTION_HOVER_MS: f32 = 110.0;

/// Duration of enter transitions in milliseconds (`tokens.json` `motionMs.enter`).
pub const MOTION_ENTER_MS: f32 = 160.0;

/// Duration of exit transitions in milliseconds (`tokens.json` `motionMs.exit`).
pub const MOTION_EXIT_MS: f32 = 120.0;

/// Duration of workspace/space transitions in milliseconds (`tokens.json` `motionMs.space`).
pub const MOTION_SPACE_MS: f32 = 220.0;

/// Duration of press feedback transitions in milliseconds.
pub const MOTION_PRESS_MS: f32 = 80.0;

/// Duration of menu, popover, and omnibox focus transitions in milliseconds.
pub const MOTION_MENU_MS: f32 = 150.0;

/// Duration of profile switch transitions in milliseconds.
pub const MOTION_PROFILE_MS: f32 = 180.0;

/// Duration of sidebar and sheet slide transitions in milliseconds.
pub const MOTION_SHEET_MS: f32 = 240.0;

/// Evaluate the standard Browsr cubic-bezier `(0.2, 0.75, 0.2, 1.0)` easing curve.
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
    // Control points: P0=(0, 0), P1=(0.2, 0.75), P2=(0.2, 1.0), P3=(1, 1).
    let (x1, y1, x2, y2) = (0.2_f32, 0.75_f32, 0.2_f32, 1.0_f32);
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

/// Semantic RGBA8 color roles from the Browsr `tokens.json` palette.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThemeTokens {
    /// Outer shell and sidebar background (`tokens.json` `chrome`).
    pub shell: [u8; 4],
    /// Elevated panel, toolbar, popover, and active surface background (`tokens.json` `panel`).
    pub panel: [u8; 4],
    /// Raised interactive and hover surface background (`tokens.json` `raised`).
    pub raised: [u8; 4],
    /// Primary foreground ink color (`tokens.json` `text`).
    pub ink: [u8; 4],
    /// Secondary muted text and icon color (`tokens.json` `muted`).
    pub secondary: [u8; 4],
    /// Hairline separator and border color (`tokens.json` `line`).
    pub separator: [u8; 4],
    /// Subtle hover and selected row background (`tokens.json` `raised`).
    pub hover: [u8; 4],
    /// Content canvas and input field background (`tokens.json` `canvas`).
    pub canvas: [u8; 4],
    /// Translucent elevated surface background for floating cards and popovers.
    pub surface_elevated: [u8; 4],
    /// Subtle hairline border and divider stroke.
    pub border_hairline: [u8; 4],
    /// Top-edge inner specular highlight for elevated chrome surfaces.
    pub inner_highlight: [u8; 4],
    /// High-contrast keyboard focus ring and primary accent color (`tokens.json` `accent`).
    pub focus_ring: [u8; 4],
    /// Soft accent background tint used for chosen and active fills (`tokens.json` `tint`).
    pub tint: [u8; 4],
    /// Accent tint alias matching `tokens.json` `tint`.
    pub accent_subtle: [u8; 4],
    /// Backdrop scrim drawn behind modal dialogs and sheets.
    pub scrim: [u8; 4],
    /// Semantic informational foreground color (`tokens.json` `info`).
    pub info: [u8; 4],
    /// Semantic error and destructive action foreground color (`tokens.json` `danger`).
    pub danger: [u8; 4],
    /// Semantic warning foreground color (`tokens.json` `warn`).
    pub warning: [u8; 4],
    /// Semantic success foreground color.
    pub success: [u8; 4],
    /// High-contrast foreground rendered on top of solid accent fills (`tokens.json` `on-accent`).
    pub on_accent: [u8; 4],
}

/// Exact light theme tokens from `tokens.json`.
pub const LIGHT_TOKENS: ThemeTokens = ThemeTokens {
    shell: [0xf7, 0xfa, 0xfb, 0xff],
    panel: [0xff, 0xff, 0xff, 0xff],
    raised: [0xe7, 0xee, 0xf2, 0xff],
    ink: [0x11, 0x1d, 0x27, 0xff],
    secondary: [0x4c, 0x60, 0x70, 0xff],
    separator: [0xc8, 0xd4, 0xda, 0xff],
    hover: [0xe7, 0xee, 0xf2, 0xff],
    canvas: [0xed, 0xf3, 0xf5, 0xff],
    surface_elevated: [0xff, 0xff, 0xff, 0xf0],
    border_hairline: [0x11, 0x1d, 0x27, 0x1a],
    inner_highlight: [0xff, 0xff, 0xff, 0xbf],
    focus_ring: [0x00, 0x6f, 0x5c, 0xff],
    tint: [0xd4, 0xf6, 0xec, 0xff],
    accent_subtle: [0xd4, 0xf6, 0xec, 0xff],
    scrim: [0x08, 0x12, 0x1a, 0x66],
    info: [0x24, 0x59, 0xa5, 0xff],
    danger: [0xae, 0x26, 0x3e, 0xff],
    warning: [0x90, 0x50, 0x00, 0xff],
    success: [0x1a, 0x7f, 0x37, 0xff],
    on_accent: [0xff, 0xff, 0xff, 0xff],
};

/// Exact dark theme tokens from `tokens.json`.
pub const DARK_TOKENS: ThemeTokens = ThemeTokens {
    shell: [0x12, 0x18, 0x20, 0xff],
    panel: [0x1b, 0x25, 0x2e, 0xff],
    raised: [0x22, 0x2f, 0x3b, 0xff],
    ink: [0xf6, 0xfa, 0xfc, 0xff],
    secondary: [0xb9, 0xc8, 0xd5, 0xff],
    separator: [0x34, 0x44, 0x52, 0xff],
    hover: [0x22, 0x2f, 0x3b, 0xff],
    canvas: [0x07, 0x0d, 0x14, 0xff],
    surface_elevated: [0x1b, 0x25, 0x2e, 0xf0],
    border_hairline: [0xf6, 0xfa, 0xfc, 0x18],
    inner_highlight: [0xff, 0xff, 0xff, 0x12],
    focus_ring: [0x4e, 0xf7, 0xcf, 0xff],
    tint: [0x17, 0x3f, 0x39, 0xff],
    accent_subtle: [0x17, 0x3f, 0x39, 0xff],
    scrim: [0x03, 0x09, 0x13, 0x88],
    info: [0x94, 0xbf, 0xff, 0xff],
    danger: [0xff, 0x98, 0x9f, 0xff],
    warning: [0xff, 0xc4, 0x85, 0xff],
    success: [0x3f, 0xb9, 0x50, 0xff],
    on_accent: [0x04, 0x25, 0x1d, 0xff],
};

/// Accent color presets matching `browser.css` `[data-accent=...]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AccentPreset {
    /// Default Browsr mint accent.
    #[default]
    Mint,
    /// Blue accent preset.
    Blue,
    /// Peach accent preset.
    Peach,
    /// Violet accent preset.
    Violet,
}

/// Return `(accent, tint)` RGBA8 colors for `preset` and theme polarity (`dark`).
#[must_use]
pub fn accent_tokens(preset: AccentPreset, dark: bool) -> ([u8; 4], [u8; 4]) {
    match (preset, dark) {
        (AccentPreset::Mint, false) => (LIGHT_TOKENS.focus_ring, LIGHT_TOKENS.tint),
        (AccentPreset::Mint, true) => (DARK_TOKENS.focus_ring, DARK_TOKENS.tint),
        (AccentPreset::Blue, false) => ([0x17, 0x4f, 0x9a, 0xff], [0xd4, 0xe6, 0xff, 0xff]),
        (AccentPreset::Blue, true) => ([0x9c, 0xc1, 0xff, 0xff], [0x23, 0x39, 0x58, 0xff]),
        (AccentPreset::Peach, false) => ([0x9c, 0x43, 0x10, 0xff], [0xff, 0xe5, 0xd2, 0xff]),
        (AccentPreset::Peach, true) => ([0xff, 0xc0, 0x8f, 0xff], [0x55, 0x35, 0x25, 0xff]),
        (AccentPreset::Violet, false) => ([0x71, 0x36, 0xac, 0xff], [0xed, 0xdd, 0xff, 0xff]),
        (AccentPreset::Violet, true) => ([0xdc, 0xbc, 0xff, 0xff], [0x42, 0x2b, 0x5d, 0xff]),
    }
}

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
    use super::{
        AccentPreset, DARK_TOKENS, LIGHT_TOKENS, ThemeTokens, accent_tokens, wcag_contrast_ratio,
    };

    fn assert_palette_contrast(label: &str, tokens: ThemeTokens) {
        let ink_65 = [tokens.ink[0], tokens.ink[1], tokens.ink[2], 166];
        let cases = [
            ("ink vs canvas", tokens.ink, tokens.canvas, 7.0),
            ("ink vs shell", tokens.ink, tokens.shell, 7.0),
            ("ink vs panel", tokens.ink, tokens.panel, 7.0),
            ("ink vs raised", tokens.ink, tokens.raised, 7.0),
            ("secondary vs panel", tokens.secondary, tokens.panel, 4.5),
            ("secondary vs shell", tokens.secondary, tokens.shell, 4.5),
            ("secondary vs canvas", tokens.secondary, tokens.canvas, 4.5),
            ("secondary vs raised", tokens.secondary, tokens.raised, 4.5),
            ("ink@65% vs panel", ink_65, tokens.panel, 4.5),
            ("focus_ring vs panel", tokens.focus_ring, tokens.panel, 3.0),
            ("focus_ring vs shell", tokens.focus_ring, tokens.shell, 3.0),
            ("focus_ring vs tint", tokens.focus_ring, tokens.tint, 4.5),
            (
                "on_accent vs focus_ring",
                tokens.on_accent,
                tokens.focus_ring,
                4.5,
            ),
            ("info vs panel", tokens.info, tokens.panel, 4.5),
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
    fn accent_presets_meet_wcag_contrast_thresholds() {
        let presets = [
            AccentPreset::Mint,
            AccentPreset::Blue,
            AccentPreset::Peach,
            AccentPreset::Violet,
        ];
        for preset in presets {
            for (dark, tokens) in [(false, LIGHT_TOKENS), (true, DARK_TOKENS)] {
                let (accent, tint) = accent_tokens(preset, dark);
                let on_panel = wcag_contrast_ratio(accent, tokens.panel);
                let on_tint = wcag_contrast_ratio(accent, tint);
                assert!(
                    on_panel >= 3.0,
                    "{preset:?} dark={dark}: accent vs panel {on_panel:.2} < 3.0"
                );
                assert!(
                    on_tint >= 4.5,
                    "{preset:?} dark={dark}: accent vs tint {on_tint:.2} < 4.5"
                );
            }
        }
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
