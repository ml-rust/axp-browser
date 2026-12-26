//! Cached premultiplied `Rgba8UnormSrgb` GPU atlas for multi-color icons, favicons, and brand marks.

use std::collections::{HashMap, VecDeque};

use super::atlas_pack::{AtlasAllocation, ShelfAtlasPacker};

/// Default square dimension for the premultiplied `Rgba8UnormSrgb` icon atlas texture.
pub const DEFAULT_RGBA_ICON_ATLAS_DIM: u32 = 1024;

/// Maximum cached entries retained in [`RgbaIconAtlas`].
pub const MAX_RGBA_ICON_ENTRIES: usize = 512;

/// Maximum resident bytes tracked by [`RgbaIconAtlas`] (16 MiB).
pub const MAX_RGBA_ICON_CACHE_BYTES: usize = 16 * 1024 * 1024;

/// Collision-safe `Eq + Hash` key for a cached multi-color icon or favicon tile.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RgbaIconKey {
    /// Stable icon or favicon identifier.
    pub icon_id: u64,
    /// Quantized logical size (`px * 65536`).
    pub size_q16: u32,
    /// Quantized display scale (`scale * 65536`).
    pub scale_q16: u32,
}

/// Metadata for a single uploaded premultiplied RGBA8 icon tile.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RgbaIconEntry {
    /// Texel allocation inside the `Rgba8UnormSrgb` atlas texture.
    pub alloc: AtlasAllocation,
    /// Normalized `[u0, v0, u1, v1]` coordinates inside the atlas.
    pub uv_rect: [f32; 4],
}

/// GPU-resident cached premultiplied `Rgba8UnormSrgb` atlas for multi-color icons and favicons.
pub struct RgbaIconAtlas {
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    packer: ShelfAtlasPacker,
    entries: HashMap<RgbaIconKey, RgbaIconEntry>,
    lru: VecDeque<RgbaIconKey>,
    resident_bytes: usize,
    generation: u64,
}

impl RgbaIconAtlas {
    /// Allocate a new premultiplied `Rgba8UnormSrgb` GPU icon atlas texture.
    #[must_use]
    pub fn new(device: &wgpu::Device, width: u32, height: u32) -> Self {
        let w = width.max(64);
        let h = height.max(64);
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("axp-shell-rgba-icon-atlas"),
            size: wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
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

    /// Borrow the `Rgba8UnormSrgb` texture view for pipeline bind groups.
    #[must_use]
    pub fn texture_view(&self) -> &wgpu::TextureView {
        &self.view
    }

    /// Return the current atlas generation (incremented on clear/eviction).
    #[must_use]
    pub const fn generation(&self) -> u64 {
        self.generation
    }

    /// Return the number of cached multi-color icons currently resident.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Return `true` when the atlas has no resident icons.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Look up a cached icon tile by exact [`RgbaIconKey`], refreshing LRU order.
    pub fn get(&mut self, key: &RgbaIconKey) -> Option<RgbaIconEntry> {
        let entry = *self.entries.get(key)?;
        if let Some(pos) = self.lru.iter().position(|k| k == key) {
            let _ = self.lru.remove(pos);
        }
        self.lru.push_back(*key);
        Some(entry)
    }

    /// Upload premultiplied RGBA8 icon pixels (`width * height * 4` bytes) into the atlas.
    pub fn insert_premul_rgba(
        &mut self,
        queue: &wgpu::Queue,
        key: RgbaIconKey,
        width: u32,
        height: u32,
        premul_rgba: &[u8],
    ) -> Option<RgbaIconEntry> {
        let row_bytes = width.checked_mul(4)?;
        let expected = (row_bytes as usize).checked_mul(height as usize)?;
        if expected == 0 || premul_rgba.len() < expected {
            return None;
        }
        if let Some(existing) = self.get(&key) {
            return Some(existing);
        }
        if self.entries.len() >= MAX_RGBA_ICON_ENTRIES
            || self.resident_bytes.saturating_add(expected) > MAX_RGBA_ICON_CACHE_BYTES
        {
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
            &premul_rgba[..expected],
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(row_bytes),
                rows_per_image: None,
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
        let (aw, ah) = self.packer.dimensions();
        let entry = RgbaIconEntry {
            alloc,
            uv_rect: alloc.uv_rect(aw, ah),
        };
        self.entries.insert(key, entry);
        self.lru.push_back(key);
        self.resident_bytes = self.resident_bytes.saturating_add(expected);
        Some(entry)
    }

    /// Evict all scale-dependent icon entries on `ScaleFactorChanged`.
    pub fn evict_for_scale_change(&mut self) {
        self.clear();
    }

    /// Clear all cached icon entries and reset the shelf packer.
    pub fn clear(&mut self) {
        self.entries.clear();
        self.lru.clear();
        self.packer.reset();
        self.resident_bytes = 0;
        self.generation = self.generation.wrapping_add(1);
    }
}
