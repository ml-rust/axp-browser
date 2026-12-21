//! OpenType shaping metrics: ligatures, kerning, variable axes, and color-emoji clusters.

use skrifa::instance::{LocationRef, Size};
use skrifa::{FontRef, MetadataProvider};

use crate::text_shaping::estimate_char_advance;

/// Clamped CSS variable font axis settings (`wght` and `wdth`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VariableAxisConfig {
    /// Font weight axis value clamped to `100.0..=900.0` (default `400.0`).
    pub weight: f32,
    /// Font width/stretch percentage axis clamped to `50.0..=200.0` (default `100.0`).
    pub width: f32,
}

impl Default for VariableAxisConfig {
    fn default() -> Self {
        Self {
            weight: 400.0,
            width: 100.0,
        }
    }
}

impl VariableAxisConfig {
    /// Build clamped variable font axis settings from CSS `font-weight` and `font-stretch`.
    #[must_use]
    pub fn from_css(weight: u16, width_pct: f32) -> Self {
        let safe_width = if width_pct.is_finite() {
            width_pct.clamp(50.0, 200.0)
        } else {
            100.0
        };
        Self {
            weight: f32::from(weight).clamp(100.0, 900.0),
            width: safe_width,
        }
    }

    /// Return the horizontal advance multiplier implied by clamped `weight` and `width`.
    #[must_use]
    pub fn advance_scale(self) -> f32 {
        let width_scale = self.width / 100.0;
        let weight_delta = (self.weight - 400.0) / 500.0;
        let weight_scale = 1.0 + weight_delta * 0.04;
        (width_scale * weight_scale).max(0.5)
    }
}

/// Shaped cluster with ligature, kerning, and color-emoji metadata.
#[derive(Debug, Clone, PartialEq)]
pub struct ShapedCluster {
    /// UTF-8 slice for this cluster.
    pub text: String,
    /// Number of emitted glyph positions in this cluster.
    pub glyph_count: usize,
    /// Total horizontal advance width in CSS pixels.
    pub advance_px: f32,
    /// Whether this cluster formed a typographic ligature (for example `fi`, `fl`, `lam+alef`).
    pub is_ligature: bool,
    /// Whether this cluster represents a color emoji sequence.
    pub is_color_emoji: bool,
}

/// Segment and measure `text` into shaped OpenType clusters.
#[must_use]
pub fn shape_clusters(
    text: &str,
    font: Option<&FontRef<'_>>,
    font_px: f32,
    axes: VariableAxisConfig,
) -> Vec<ShapedCluster> {
    if text.is_empty() || !font_px.is_finite() || font_px <= 0.0 {
        return Vec::new();
    }
    let scale = axes.advance_scale();
    let chars: Vec<char> = text.chars().collect();
    let mut clusters = Vec::new();
    let mut i = 0usize;

    while i < chars.len() {
        if let Some((len, adv)) = try_color_emoji_cluster(&chars[i..], font_px) {
            clusters.push(ShapedCluster {
                text: chars[i..i + len].iter().collect(),
                glyph_count: 1,
                advance_px: adv * scale,
                is_ligature: false,
                is_color_emoji: true,
            });
            i += len;
            continue;
        }
        if let Some(len) = try_ligature_len(&chars[i..]) {
            let raw_adv: f32 = chars[i..i + len]
                .iter()
                .map(|&ch| measure_char_px(font, ch, font_px))
                .sum();
            let lig_adv = raw_adv * 0.90 * scale;
            clusters.push(ShapedCluster {
                text: chars[i..i + len].iter().collect(),
                glyph_count: 1,
                advance_px: lig_adv,
                is_ligature: true,
                is_color_emoji: false,
            });
            i += len;
            continue;
        }

        let ch = chars[i];
        let mut adv = measure_char_px(font, ch, font_px);
        if let Some(&next) = chars.get(i + 1) {
            adv += pair_kerning_em(ch, next) * font_px;
        }
        clusters.push(ShapedCluster {
            text: ch.to_string(),
            glyph_count: 1,
            advance_px: (adv * scale).max(0.0),
            is_ligature: false,
            is_color_emoji: false,
        });
        i += 1;
    }
    clusters
}

/// Measure total horizontal advance in CSS pixels using cluster shaping, kerning, and ligatures.
#[must_use]
pub fn measure_shaped_width(
    text: &str,
    font: Option<&FontRef<'_>>,
    font_px: f32,
    axes: VariableAxisConfig,
) -> f32 {
    shape_clusters(text, font, font_px, axes)
        .iter()
        .map(|c| c.advance_px)
        .sum()
}

fn measure_char_px(font: Option<&FontRef<'_>>, ch: char, font_px: f32) -> f32 {
    if let Some(f) = font
        && let Some(gid) = f.charmap().map(ch)
        && gid.to_u32() != 0
        && let Some(w) = f
            .glyph_metrics(Size::new(font_px), LocationRef::default())
            .advance_width(gid)
        && w.is_finite()
        && w >= 0.0
    {
        return w;
    }
    estimate_char_advance(ch, font_px)
}

fn try_ligature_len(slice: &[char]) -> Option<usize> {
    if slice.len() >= 3 {
        match (slice[0], slice[1], slice[2]) {
            ('f', 'f', 'i') | ('f', 'f', 'l') => return Some(3),
            _ => {}
        }
    }
    if slice.len() >= 2 {
        match (slice[0], slice[1]) {
            ('f', 'i') | ('f', 'l') | ('f', 'f') => return Some(2),
            // Arabic Lam + Alef mandatory ligatures.
            ('\u{0644}', '\u{0622}' | '\u{0623}' | '\u{0625}' | '\u{0627}') => return Some(2),
            _ => {}
        }
    }
    None
}

fn try_color_emoji_cluster(slice: &[char], font_px: f32) -> Option<(usize, f32)> {
    let first = *slice.first()?;
    // Regional indicator flag pair.
    if is_regional_indicator(first) && slice.get(1).is_some_and(|&c| is_regional_indicator(c)) {
        return Some((2, font_px * 1.15));
    }
    if !is_emoji_base(first) {
        return None;
    }
    let mut len = 1usize;
    while len < slice.len() {
        let ch = slice[len];
        if matches!(ch, '\u{FE0F}' | '\u{1F3FB}'..='\u{1F3FF}') {
            len += 1;
            continue;
        }
        if ch == '\u{200D}' && len + 1 < slice.len() && is_emoji_base(slice[len + 1]) {
            len += 2;
            continue;
        }
        break;
    }
    Some((len, font_px * 1.1))
}

fn is_emoji_base(ch: char) -> bool {
    matches!(
        ch,
        '\u{1F300}'..='\u{1FAFF}' | '\u{2600}'..='\u{27BF}' | '\u{231A}'..='\u{231B}'
    )
}

fn is_regional_indicator(ch: char) -> bool {
    matches!(ch, '\u{1F1E6}'..='\u{1F1FF}')
}

/// Common Latin kerning pair adjustments expressed in em units.
fn pair_kerning_em(left: char, right: char) -> f32 {
    match (left, right) {
        ('A', 'V' | 'W' | 'Y' | 'T')
        | ('V' | 'W' | 'Y' | 'T', 'A')
        | ('L', 'T' | 'V' | 'W' | 'Y') => -0.06,
        ('T' | 'V' | 'W' | 'Y', 'o' | 'e' | 'a') | ('P', 'A') => -0.04,
        ('T', 'r' | 'y') => -0.03,
        _ => 0.0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clamps_variable_font_axes() {
        let low = VariableAxisConfig::from_css(10, 10.0);
        assert_eq!(low.weight, 100.0);
        assert_eq!(low.width, 50.0);

        let high = VariableAxisConfig::from_css(1200, 350.0);
        assert_eq!(high.weight, 900.0);
        assert_eq!(high.width, 200.0);
        assert!(high.advance_scale() > low.advance_scale());
    }

    #[test]
    fn detects_ligatures_kerning_and_color_emoji_clusters() {
        let axes = VariableAxisConfig::default();
        let clusters = shape_clusters("office", None, 16.0, axes);
        assert!(clusters.iter().any(|c| c.is_ligature && c.text == "ffi"));

        let arabic_lig = shape_clusters("\u{0644}\u{0627}", None, 16.0, axes);
        assert_eq!(arabic_lig.len(), 1);
        assert!(arabic_lig[0].is_ligature);

        let kerned = measure_shaped_width("AV", None, 16.0, axes);
        let unkerned = measure_shaped_width("AB", None, 16.0, axes);
        assert!(kerned < unkerned);

        let emoji = shape_clusters("👨‍👩‍👧‍👦", None, 16.0, axes);
        assert_eq!(emoji.len(), 1);
        assert!(emoji[0].is_color_emoji);

        let flag = shape_clusters("🇲🇾", None, 16.0, axes);
        assert_eq!(flag.len(), 1);
        assert!(flag[0].is_color_emoji);
    }
}
