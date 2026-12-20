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
};

/// Resolve the semantic [`ThemeTokens`] palette for a [`ThemeMode`].
#[must_use]
pub fn tokens_for_theme(theme: ThemeMode) -> ThemeTokens {
    match theme {
        ThemeMode::Light => LIGHT_TOKENS,
        ThemeMode::Dark | ThemeMode::System => DARK_TOKENS,
    }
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
