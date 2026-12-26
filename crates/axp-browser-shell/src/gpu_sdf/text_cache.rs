//! Collision-safe `ChromeTextCache` (LRU 512 entries, 16 MiB cap) and single-channel
//! `R8Unorm` GPU [`ChromeGlyphAtlas`] shared by chrome glyphs and monochrome UI icons.

use std::collections::{HashMap, VecDeque};

use super::atlas_pack::{AtlasAllocation, ShelfAtlasPacker};

/// Default square dimension for the `R8Unorm` glyph & monochrome icon atlas texture.
pub const DEFAULT_R8_ATLAS_DIM: u32 = 2048;

/// Maximum entries retained in [`ChromeTextCache`].
pub const MAX_CHROME_TEXT_CACHE_ENTRIES: usize = 512;

/// Maximum resident bytes tracked by [`ChromeTextCache`] (16 MiB).
pub const MAX_CHROME_TEXT_CACHE_BYTES: usize = 16 * 1024 * 1024;

/// Maximum glyphs retained per shaped run entry.
pub const MAX_SHAPED_RUN_GLYPHS: usize = 512;

/// Collision-safe `Eq + Hash` key for a single-channel `R8Unorm` glyph or monochrome icon mask.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct GlyphAtlasKey {
    /// Font identifier (`0` = Sans, `1` = Mono, `2` = Monochrome UI icon namespace).
    pub font_id: u32,
    /// Glyph ID or monochrome icon ID.
    pub glyph_id: u32,
    /// Quantized logical size (`px * 65536` or fixed Q16).
    pub size_q16: u32,
    /// Quantized display scale (`scale * 65536`).
    pub scale_q16: u32,
    /// Horizontal subpixel phase bin (`0..=3`).
    pub subpixel_bin: u8,
}

/// Metadata for a single uploaded tile in [`ChromeGlyphAtlas`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GlyphAtlasEntry {
    /// Texel allocation inside the `R8Unorm` atlas texture.
    pub alloc: AtlasAllocation,
    /// Normalized `[u0, v0, u1, v1]` coordinates inside the atlas.
    pub uv_rect: [f32; 4],
    /// Horizontal bearing offset in physical pixels.
    pub bearing_x: f32,
    /// Vertical bearing offset in physical pixels.
    pub bearing_y: f32,
    /// Horizontal advance in physical pixels.
    pub advance_x: f32,
}

/// GPU-resident single-channel `R8Unorm` atlas for chrome glyphs and monochrome UI icons.
pub struct ChromeGlyphAtlas {
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    packer: ShelfAtlasPacker,
    entries: HashMap<GlyphAtlasKey, GlyphAtlasEntry>,
    lru: VecDeque<GlyphAtlasKey>,
    resident_bytes: usize,
    generation: u64,
}

impl ChromeGlyphAtlas {
    /// Allocate a new `R8Unorm` GPU atlas texture of `(width, height)` texels.
    #[must_use]
    pub fn new(device: &wgpu::Device, width: u32, height: u32) -> Self {
        let w = width.max(64);
        let h = height.max(64);
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("axp-shell-r8-glyph-atlas"),
            size: wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        Self {
            texture,
            view,
            packer: ShelfAtlasPacker::new(w, h),
            entries: HashMap::new(),
            lru: VecDeque::new(),
            resident_bytes: 0,
            generation: 1,
        }
    }

    /// Borrow the `R8Unorm` texture view for pipeline bind groups.
    #[must_use]
    pub fn texture_view(&self) -> &wgpu::TextureView {
        &self.view
    }

    /// Return the current atlas generation (incremented on clear/eviction).
    #[must_use]
    pub const fn generation(&self) -> u64 {
        self.generation
    }

    /// Return the number of cached glyph/icon tiles currently resident.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Return `true` when the atlas has no resident entries.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Look up an existing tile by exact `GlyphAtlasKey`, refreshing its LRU position.
    pub fn get(&mut self, key: &GlyphAtlasKey) -> Option<GlyphAtlasEntry> {
        let entry = *self.entries.get(key)?;
        self.touch_lru(*key);
        Some(entry)
    }

    /// Upload a single-channel `R8Unorm` coverage mask (`width * height` bytes) into the atlas.
    ///
    /// If the atlas shelf is full or the byte budget is exceeded, resets the atlas cleanly and
    /// retries placement so callers never fail on long-running sessions.
    #[allow(clippy::too_many_arguments)]
    pub fn insert_r8_mask(
        &mut self,
        queue: &wgpu::Queue,
        key: GlyphAtlasKey,
        width: u32,
        height: u32,
        coverage_r8: &[u8],
        bearing_x: f32,
        bearing_y: f32,
        advance_x: f32,
    ) -> Option<GlyphAtlasEntry> {
        let expected = (width as usize).checked_mul(height as usize)?;
        if expected == 0 || coverage_r8.len() < expected {
            return None;
        }
        if let Some(existing) = self.get(&key) {
            return Some(existing);
        }
        if self.resident_bytes.saturating_add(expected) > MAX_CHROME_TEXT_CACHE_BYTES {
            self.clear();
        }
        let alloc = match self.packer.allocate(width, height) {
            Some(a) => a,
            None => {
                self.clear();
                self.packer.allocate(width, height)?
            }
        };
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &self.texture,
                mip_level: 0,
                origin: wgpu::Origin3d {
                    x: alloc.x,
                    y: alloc.y,
                    z: 0,
                },
                aspect: wgpu::TextureAspect::All,
            },
            &coverage_r8[..expected],
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(width),
                rows_per_image: None,
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
        let (aw, ah) = self.packer.dimensions();
        let entry = GlyphAtlasEntry {
            alloc,
            uv_rect: alloc.uv_rect(aw, ah),
            bearing_x,
            bearing_y,
            advance_x,
        };
        self.entries.insert(key, entry);
        self.lru.push_back(key);
        self.resident_bytes = self.resident_bytes.saturating_add(expected);
        Some(entry)
    }

    /// Evict all scale-dependent glyph/icon entries (called on `ScaleFactorChanged`).
    pub fn evict_for_scale_change(&mut self) {
        self.clear();
    }

    /// Clear all resident atlas entries and reset the shelf packer.
    pub fn clear(&mut self) {
        self.entries.clear();
        self.lru.clear();
        self.packer.reset();
        self.resident_bytes = 0;
        self.generation = self.generation.wrapping_add(1);
    }

    fn touch_lru(&mut self, key: GlyphAtlasKey) {
        if let Some(pos) = self.lru.iter().position(|k| k == &key) {
            let _ = self.lru.remove(pos);
        }
        self.lru.push_back(key);
    }
}

/// Collision-safe `Eq + Hash` key for a shaped chrome text run (never a bare hash).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ShapedRunKey {
    /// Exact text string.
    pub text: String,
    /// Font preset / weight identifier.
    pub font_id: u32,
    /// Quantized font size (`px * 65536`).
    pub size_q16: u32,
    /// Quantized display scale (`scale * 65536`).
    pub scale_q16: u32,
    /// Maximum layout width in physical pixels.
    pub max_width_px: u32,
}

/// Cached shaped glyph run stored in [`ChromeTextCache`].
#[derive(Debug, Clone, PartialEq)]
pub struct ShapedRunCacheEntry {
    /// Ordered glyph atlas keys and their `(x_px, y_px)` offsets relative to run origin.
    pub glyphs: Vec<(GlyphAtlasKey, f32, f32)>,
    /// Total advance width in physical pixels.
    pub advance_width_px: f32,
    /// Estimated memory footprint in bytes.
    pub approx_bytes: usize,
}

/// Collision-safe LRU cache (512 entries, 16 MiB cap) for shaped chrome text runs.
#[derive(Debug)]
pub struct ChromeTextCache {
    entries: HashMap<ShapedRunKey, ShapedRunCacheEntry>,
    lru: VecDeque<ShapedRunKey>,
    max_entries: usize,
    max_bytes: usize,
    resident_bytes: usize,
}

impl Default for ChromeTextCache {
    fn default() -> Self {
        Self::new()
    }
}

impl ChromeTextCache {
    /// Create a cache bounded to [`MAX_CHROME_TEXT_CACHE_ENTRIES`] (512) and
    /// [`MAX_CHROME_TEXT_CACHE_BYTES`] (16 MiB).
    #[must_use]
    pub fn new() -> Self {
        Self::with_limits(MAX_CHROME_TEXT_CACHE_ENTRIES, MAX_CHROME_TEXT_CACHE_BYTES)
    }

    /// Create a cache with explicit entry and byte limits.
    #[must_use]
    pub fn with_limits(max_entries: usize, max_bytes: usize) -> Self {
        Self {
            entries: HashMap::new(),
            lru: VecDeque::new(),
            max_entries: max_entries.max(1),
            max_bytes: max_bytes.max(1024),
            resident_bytes: 0,
        }
    }

    /// Number of cached shaped runs currently resident.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Return `true` when no runs are cached.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Current tracked byte footprint.
    #[must_use]
    pub const fn resident_bytes(&self) -> usize {
        self.resident_bytes
    }

    /// Look up a cached shaped run by full `Eq` key, updating LRU recency.
    pub fn get(&mut self, key: &ShapedRunKey) -> Option<&ShapedRunCacheEntry> {
        if !self.entries.contains_key(key) {
            return None;
        }
        if let Some(pos) = self.lru.iter().position(|k| k == key)
            && let Some(moved) = self.lru.remove(pos)
        {
            self.lru.push_back(moved);
        }
        self.entries.get(key)
    }

    /// Insert or replace a shaped run entry, evicting LRU entries to enforce entry and byte caps.
    pub fn insert(&mut self, key: ShapedRunKey, mut entry: ShapedRunCacheEntry) {
        entry.glyphs.truncate(MAX_SHAPED_RUN_GLYPHS);
        let entry_bytes = entry
            .approx_bytes
            .max(key.text.len().saturating_add(entry.glyphs.len() * 32));
        entry.approx_bytes = entry_bytes;

        if let Some(prev) = self.entries.remove(&key) {
            self.resident_bytes = self.resident_bytes.saturating_sub(prev.approx_bytes);
            if let Some(pos) = self.lru.iter().position(|k| k == &key) {
                let _ = self.lru.remove(pos);
            }
        }

        while (self.entries.len() >= self.max_entries
            || self.resident_bytes.saturating_add(entry_bytes) > self.max_bytes)
            && let Some(oldest) = self.lru.pop_front()
        {
            if let Some(removed) = self.entries.remove(&oldest) {
                self.resident_bytes = self.resident_bytes.saturating_sub(removed.approx_bytes);
            }
        }

        self.resident_bytes = self.resident_bytes.saturating_add(entry_bytes);
        self.lru.push_back(key.clone());
        self.entries.insert(key, entry);
    }

    /// Evict all cached runs on `ScaleFactorChanged`.
    pub fn evict_for_scale_change(&mut self) {
        self.entries.clear();
        self.lru.clear();
        self.resident_bytes = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_key(text: &str) -> ShapedRunKey {
        ShapedRunKey {
            text: text.to_owned(),
            font_id: 0,
            size_q16: 14 << 16,
            scale_q16: 1 << 16,
            max_width_px: 300,
        }
    }

    #[test]
    fn text_cache_enforces_lru_entry_and_byte_caps() {
        let mut cache = ChromeTextCache::with_limits(2, 4096);
        let entry = ShapedRunCacheEntry {
            glyphs: Vec::new(),
            advance_width_px: 40.0,
            approx_bytes: 512,
        };
        cache.insert(sample_key("first"), entry.clone());
        cache.insert(sample_key("second"), entry.clone());
        // Touch "first" so "second" becomes LRU.
        assert!(cache.get(&sample_key("first")).is_some());
        cache.insert(sample_key("third"), entry);

        assert_eq!(cache.len(), 2);
        assert!(cache.get(&sample_key("first")).is_some());
        assert!(cache.get(&sample_key("third")).is_some());
        assert!(cache.get(&sample_key("second")).is_none());

        cache.evict_for_scale_change();
        assert!(cache.is_empty());
        assert_eq!(cache.resident_bytes(), 0);
    }
}
