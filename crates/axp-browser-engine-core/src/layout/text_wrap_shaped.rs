//! Single-pass shaped-paragraph measurement cache for greedy line wrapping.

use skrifa::FontRef;
use skrifa::raw::TableProvider;

use super::text_measure::measure_line_width;
use crate::opentype_shaper::shape_run_opentype_detailed;
use crate::shaping_metrics::{VariableAxisConfig, shape_clusters};
use crate::text_shaping::{ScriptKind, TextDirection, needs_shaping};

/// Per-glyph metadata captured once for a paragraph to answer sub-slice width queries.
#[derive(Debug, Clone, Copy)]
struct ShapedSpanEntry {
    cluster: usize,
    x_advance: f32,
    gpos_adjusted: bool,
}

/// A paragraph shaped once with exact boundary checks for ligatures and GPOS kerning.
pub(crate) struct ShapedParagraph<'a> {
    font: Option<&'a FontRef<'a>>,
    text: &'a str,
    font_px: f32,
    axes: VariableAxisConfig,
    full_width: f32,
    entries: Vec<ShapedSpanEntry>,
    has_entries: bool,
    hit_pair_or_context_gpos: bool,
    single_space_w: Option<f32>,
}

impl<'a> ShapedParagraph<'a> {
    /// Shape `text` once into glyph clusters for repeated word/line width queries.
    #[must_use]
    pub(crate) fn new(
        font: Option<&'a FontRef<'a>>,
        text: &'a str,
        font_px: f32,
        axes: VariableAxisConfig,
    ) -> Self {
        if text.is_empty() || !font_px.is_finite() || font_px <= 0.0 {
            return Self {
                font,
                text,
                font_px,
                axes,
                full_width: 0.0,
                entries: Vec::new(),
                has_entries: false,
                hit_pair_or_context_gpos: false,
                single_space_w: None,
            };
        }

        if let Some(f) = font
            && !needs_shaping(text)
            && (f.gsub().is_ok() || f.gpos().is_ok())
        {
            let detailed = shape_run_opentype_detailed(
                f,
                text,
                ScriptKind::Latin,
                TextDirection::Ltr,
                font_px,
                axes,
            );
            let mut entries = Vec::with_capacity(detailed.glyphs.len());
            let mut full_width = 0.0f32;
            for (i, g) in detailed.glyphs.iter().enumerate() {
                let adj = detailed.gpos_adjusted.get(i).copied().unwrap_or(false);
                entries.push(ShapedSpanEntry {
                    cluster: g.cluster as usize,
                    x_advance: g.x_advance,
                    gpos_adjusted: adj,
                });
                full_width += g.x_advance;
            }
            return Self {
                font,
                text,
                font_px,
                axes,
                full_width,
                entries,
                has_entries: true,
                hit_pair_or_context_gpos: detailed.hit_pair_or_context_gpos,
                single_space_w: None,
            };
        }

        if !needs_shaping(text) {
            let clusters = shape_clusters(text, font, font_px, axes);
            let mut entries = Vec::with_capacity(clusters.len());
            let mut byte_pos = 0usize;
            let mut full_width = 0.0f32;
            for c in clusters {
                let has_kern_or_lig = c.is_ligature || c.text.len() > 1;
                entries.push(ShapedSpanEntry {
                    cluster: byte_pos,
                    x_advance: c.advance_px,
                    gpos_adjusted: has_kern_or_lig,
                });
                byte_pos = byte_pos.saturating_add(c.text.len());
                full_width += c.advance_px;
            }
            return Self {
                font,
                text,
                font_px,
                axes,
                full_width,
                entries,
                has_entries: true,
                hit_pair_or_context_gpos: true,
                single_space_w: None,
            };
        }

        let full_width = measure_line_width(font, text, font_px, axes);
        Self {
            font,
            text,
            font_px,
            axes,
            full_width,
            entries: Vec::new(),
            has_entries: false,
            hit_pair_or_context_gpos: true,
            single_space_w: None,
        }
    }

    /// Return the full shaped width of the paragraph.
    #[inline]
    #[must_use]
    pub(crate) fn full_width(&self) -> f32 {
        self.full_width
    }

    /// Return the advance width of a single ASCII space, computed at most once.
    #[must_use]
    pub(crate) fn single_space_width(&mut self) -> f32 {
        if let Some(w) = self.single_space_w {
            return w;
        }
        let w = measure_line_width(self.font, " ", self.font_px, self.axes);
        self.single_space_w = Some(w);
        w
    }

    /// Return the width of `self.text[start..end]`, summing shaped advances unless a break
    /// boundary splits a ligature or touches a GPOS-adjusted glyph.
    #[must_use]
    pub(crate) fn span_width(&self, start: usize, end: usize) -> f32 {
        if start >= end || end > self.text.len() {
            return 0.0;
        }
        if start == 0 && end == self.text.len() {
            return self.full_width;
        }
        if !self.has_entries {
            return measure_line_width(self.font, &self.text[start..end], self.font_px, self.axes);
        }

        let lo = self.entries.partition_point(|e| e.cluster < start);
        let hi = self.entries.partition_point(|e| e.cluster < end);

        if self.boundary_needs_reshape(start, end, lo, hi) {
            return measure_line_width(self.font, &self.text[start..end], self.font_px, self.axes);
        }

        let mut sum = 0.0f32;
        for entry in &self.entries[lo..hi] {
            sum += entry.x_advance;
        }
        sum
    }

    /// Return `true` when slicing at `[start..end)` splits a ligature cluster or touches a
    /// glyph adjusted by GPOS (such as kerning across the break boundary).
    fn boundary_needs_reshape(&self, start: usize, end: usize, lo: usize, hi: usize) -> bool {
        if start > 0 {
            let starts_on_cluster = self.entries.get(lo).is_some_and(|e| e.cluster == start);
            if !starts_on_cluster {
                // `start` falls inside a multi-byte/ligature cluster.
                return true;
            }
            if lo > 0 && self.entries[lo - 1].gpos_adjusted {
                return true;
            }
            if self.entries.get(lo).is_some_and(|e| e.gpos_adjusted) {
                return true;
            }
        }
        if end < self.text.len() {
            let ends_on_cluster = self.entries.get(hi).is_some_and(|e| e.cluster == end);
            if !ends_on_cluster {
                // `end` falls inside a multi-byte/ligature cluster.
                return true;
            }
            if hi > 0 && self.entries[hi - 1].gpos_adjusted {
                return true;
            }
            if self.hit_pair_or_context_gpos
                && self.entries.get(hi).is_some_and(|e| e.gpos_adjusted)
            {
                return true;
            }
        }
        false
    }
}
