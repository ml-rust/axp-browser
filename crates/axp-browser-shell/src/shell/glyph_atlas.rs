//! Bounded glyph alpha atlas and horizontal fade-mask helper for Orlo v1.400 chrome text.
//!
//! Tracks cache hit/miss rates and text-rendering audit counters (bitmap fallbacks
//! and label overflow bleeds) without unbounded memory growth.

use std::collections::{HashMap, VecDeque};

/// Default upper bound on cached glyph alpha bitmaps in [`GlyphAtlas`].
pub const MAX_GLYPH_ATLAS_ENTRIES: usize = 2048;

/// Orlo v1.400 font family role used to key cached chrome glyphs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum OrloFontRole {
    /// Orlo Sans UI text face.
    Sans,
    /// Orlo Mono tabular/code face.
    Mono,
    /// Orlo Arabic script companion face.
    Arabic,
}

/// Cache key identifying a rasterized Orlo glyph at fixed quantized size and variation axes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct GlyphKey {
    /// Font role (Sans, Mono, or Arabic).
    pub role: OrloFontRole,
    /// Font-internal glyph ID.
    pub glyph_id: u32,
    /// Font size in logical pixels multiplied by 4 (quarter-pixel quantization).
    pub size_px_x4: u16,
    /// Weight axis (`wght`) multiplied by 10.
    pub wght_x10: u16,
    /// Optical size axis (`opsz`) multiplied by 10.
    pub opsz_x10: u16,
}

/// Single rasterized grayscale alpha glyph stored inside [`GlyphAtlas`].
#[derive(Clone, Debug, PartialEq)]
pub struct CachedGlyph {
    /// Bitmap width in pixels.
    pub width: u32,
    /// Bitmap height in pixels.
    pub height: u32,
    /// Horizontal advance in pixels.
    pub advance_x: f32,
    /// Row-major 8-bit coverage alpha mask (`width * height` bytes).
    pub alpha: Vec<u8>,
}

/// Snapshot of chrome text-rendering quality and cache metrics.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TextRenderAudit {
    /// Number of times text fell back to a bitmap font instead of vector Orlo outlines.
    pub bitmap_fallback_count: u32,
    /// Number of times rendered label ink bled past its clipping/fade boundary.
    pub overflow_bleed_count: u32,
    /// Total glyph atlas lookup hits.
    pub cache_hits: u64,
    /// Total glyph atlas lookup misses (rasterizations inserted).
    pub cache_misses: u64,
}

/// Bounded FIFO glyph alpha atlas with hit/miss and quality audit counters.
#[derive(Debug)]
pub struct GlyphAtlas {
    entries: HashMap<GlyphKey, CachedGlyph>,
    order: VecDeque<GlyphKey>,
    capacity: usize,
    audit: TextRenderAudit,
}

impl Default for GlyphAtlas {
    fn default() -> Self {
        Self::new()
    }
}

impl GlyphAtlas {
    /// Creates an empty atlas bounded to [`MAX_GLYPH_ATLAS_ENTRIES`].
    #[must_use]
    pub fn new() -> Self {
        Self::with_capacity(MAX_GLYPH_ATLAS_ENTRIES)
    }

    /// Creates an empty atlas bounded to `cap` entries (minimum `1`).
    #[must_use]
    pub fn with_capacity(cap: usize) -> Self {
        let capacity = cap.max(1);
        Self {
            entries: HashMap::with_capacity(capacity.min(MAX_GLYPH_ATLAS_ENTRIES)),
            order: VecDeque::with_capacity(capacity.min(MAX_GLYPH_ATLAS_ENTRIES)),
            capacity,
            audit: TextRenderAudit::default(),
        }
    }

    /// Returns a reference to the cached glyph for `key`, inserting `f()` on a miss.
    ///
    /// Evicts the oldest inserted entry when the atlas is already at capacity.
    pub fn get_or_insert_with<F>(&mut self, key: GlyphKey, f: F) -> &CachedGlyph
    where
        F: FnOnce() -> CachedGlyph,
    {
        if self.entries.contains_key(&key) {
            self.audit.cache_hits = self.audit.cache_hits.saturating_add(1);
        } else {
            if self.entries.len() >= self.capacity
                && let Some(oldest) = self.order.pop_front()
            {
                self.entries.remove(&oldest);
            }
            self.order.push_back(key);
            self.audit.cache_misses = self.audit.cache_misses.saturating_add(1);
        }
        self.entries.entry(key).or_insert_with(f)
    }

    /// Returns the number of cached glyphs currently retained.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Returns `true` when no glyphs are cached.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Returns a snapshot of the current [`TextRenderAudit`] counters.
    #[must_use]
    pub fn audit(&self) -> TextRenderAudit {
        self.audit
    }

    /// Increments the bitmap fallback audit counter.
    pub fn record_bitmap_fallback(&mut self) {
        self.audit.bitmap_fallback_count = self.audit.bitmap_fallback_count.saturating_add(1);
    }

    /// Increments the label overflow bleed audit counter.
    pub fn record_overflow_bleed(&mut self) {
        self.audit.overflow_bleed_count = self.audit.overflow_bleed_count.saturating_add(1);
    }

    /// Resets all [`TextRenderAudit`] counters to zero without clearing cached glyphs.
    pub fn reset_audit(&mut self) {
        self.audit = TextRenderAudit::default();
    }
}

/// Blends trailing label pixels smoothly into `bg` over `fade_width_px` (`20px * scale`).
///
/// Operates on a tightly packed RGBA8 framebuffer with row stride `stride_px` pixels.
/// The left edge (`dx = 0`) preserves the original pixel; the right edge
/// (`dx = fade_width_px - 1`) blends fully into `bg`. Out-of-bounds pixels are skipped.
pub fn apply_horizontal_fade_mask(
    buf: &mut [u8],
    stride_px: u32,
    start_x: u32,
    y: u32,
    height: u32,
    fade_width_px: u32,
    bg: [u8; 4],
) {
    if stride_px == 0 || height == 0 || fade_width_px == 0 {
        return;
    }
    let denom = if fade_width_px > 1 {
        (fade_width_px - 1) as f32
    } else {
        1.0
    };
    let end_y = y.saturating_add(height);
    for row in y..end_y {
        let row_base = (row as usize).saturating_mul(stride_px as usize);
        for dx in 0..fade_width_px {
            let x = start_x.saturating_add(dx);
            if x >= stride_px {
                break;
            }
            let byte_idx = row_base.saturating_add(x as usize).saturating_mul(4);
            let Some(px) = buf.get_mut(byte_idx..byte_idx.saturating_add(4)) else {
                continue;
            };
            let t = if fade_width_px > 1 {
                dx as f32 / denom
            } else {
                1.0
            };
            let inv_t = 1.0 - t;
            for (dst, &bg_c) in px.iter_mut().zip(bg.iter()) {
                let blended = (f32::from(*dst) * inv_t + f32::from(bg_c) * t).round();
                *dst = blended.clamp(0.0, 255.0) as u8;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(glyph_id: u32) -> GlyphKey {
        GlyphKey {
            role: OrloFontRole::Sans,
            glyph_id,
            size_px_x4: 52,
            wght_x10: 4000,
            opsz_x10: 130,
        }
    }

    fn glyph(advance_x: f32) -> CachedGlyph {
        CachedGlyph {
            width: 8,
            height: 12,
            advance_x,
            alpha: vec![255; 96],
        }
    }

    #[test]
    fn hit_miss_counting_and_cached_lookup() {
        let mut atlas = GlyphAtlas::new();
        assert!(atlas.is_empty());
        assert_eq!(atlas.len(), 0);

        let g1 = atlas.get_or_insert_with(key(10), || glyph(7.5)).advance_x;
        assert_eq!(g1, 7.5);
        assert_eq!(atlas.len(), 1);
        assert!(!atlas.is_empty());

        let mut called = false;
        let g2 = atlas
            .get_or_insert_with(key(10), || {
                called = true;
                glyph(99.0)
            })
            .advance_x;
        assert!(!called);
        assert_eq!(g2, 7.5);

        let audit = atlas.audit();
        assert_eq!(audit.cache_hits, 1);
        assert_eq!(audit.cache_misses, 1);
    }

    #[test]
    fn bounded_eviction_removes_oldest_at_capacity() {
        let mut atlas = GlyphAtlas::with_capacity(2);
        atlas.get_or_insert_with(key(1), || glyph(1.0));
        atlas.get_or_insert_with(key(2), || glyph(2.0));
        assert_eq!(atlas.len(), 2);

        // Inserting key(3) must evict key(1).
        atlas.get_or_insert_with(key(3), || glyph(3.0));
        assert_eq!(atlas.len(), 2);

        // key(2) should still be a hit.
        let mut missed = false;
        atlas.get_or_insert_with(key(2), || {
            missed = true;
            glyph(20.0)
        });
        assert!(!missed);

        // key(1) should now be a miss and evict key(2).
        let mut re_inserted = false;
        let g1 = atlas
            .get_or_insert_with(key(1), || {
                re_inserted = true;
                glyph(11.0)
            })
            .advance_x;
        assert!(re_inserted);
        assert_eq!(g1, 11.0);
        assert_eq!(atlas.len(), 2);
    }

    #[test]
    fn audit_counters_increment_and_reset() {
        let mut atlas = GlyphAtlas::new();
        atlas.record_bitmap_fallback();
        atlas.record_bitmap_fallback();
        atlas.record_overflow_bleed();
        atlas.get_or_insert_with(key(7), || glyph(5.0));

        let before = atlas.audit();
        assert_eq!(before.bitmap_fallback_count, 2);
        assert_eq!(before.overflow_bleed_count, 1);
        assert_eq!(before.cache_misses, 1);

        atlas.reset_audit();
        let after = atlas.audit();
        assert_eq!(after, TextRenderAudit::default());
        assert_eq!(atlas.len(), 1);
    }

    #[test]
    fn horizontal_fade_mask_preserves_left_and_blends_right_to_bg() {
        let width = 8u32;
        let height = 2u32;
        let fg = [240u8, 250, 255, 255];
        let bg = [12u8, 20, 30, 255];
        let mut buf = Vec::with_capacity((width * height * 4) as usize);
        for _ in 0..(width * height) {
            buf.extend_from_slice(&fg);
        }

        apply_horizontal_fade_mask(&mut buf, width, 2, 0, height, 4, bg);

        for row in 0..height as usize {
            let row_off = row * width as usize * 4;
            // Pixels before start_x stay untouched.
            assert_eq!(&buf[row_off..row_off + 4], &fg);
            // Left edge of fade (dx=0) is preserved.
            assert_eq!(&buf[row_off + 8..row_off + 12], &fg);
            // Interior pixels move monotonically toward bg.
            let mid = &buf[row_off + 12..row_off + 16];
            assert!(mid[0] < fg[0] && mid[0] > bg[0]);
            // Right edge of fade (dx=3) equals bg.
            assert_eq!(&buf[row_off + 20..row_off + 24], &bg);
            // Pixels after fade remain untouched.
            assert_eq!(&buf[row_off + 24..row_off + 28], &fg);
        }
    }
}
