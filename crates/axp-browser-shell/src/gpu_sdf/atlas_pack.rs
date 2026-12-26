//! Shelf-based 2D rectangle packer for GPU glyph and icon atlas textures.

/// Allocated tile region inside a 2D GPU atlas texture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AtlasAllocation {
    /// Tile X origin in texels.
    pub x: u32,
    /// Tile Y origin in texels.
    pub y: u32,
    /// Tile width in texels.
    pub width: u32,
    /// Tile height in texels.
    pub height: u32,
}

impl AtlasAllocation {
    /// Convert this texel rectangle into normalized `[u0, v0, u1, v1]` coordinates.
    #[must_use]
    pub fn uv_rect(self, atlas_w: u32, atlas_h: u32) -> [f32; 4] {
        let aw = atlas_w.max(1) as f32;
        let ah = atlas_h.max(1) as f32;
        [
            self.x as f32 / aw,
            self.y as f32 / ah,
            (self.x + self.width) as f32 / aw,
            (self.y + self.height) as f32 / ah,
        ]
    }
}

/// Deterministic shelf packer with 1px gutter padding between tiles to prevent bilinear bleed.
#[derive(Debug, Clone)]
pub struct ShelfAtlasPacker {
    width: u32,
    height: u32,
    cursor_x: u32,
    cursor_y: u32,
    shelf_height: u32,
}

impl ShelfAtlasPacker {
    /// Create a new packer for an atlas of `(width, height)` texels.
    #[must_use]
    pub const fn new(width: u32, height: u32) -> Self {
        Self {
            width,
            height,
            cursor_x: 1,
            cursor_y: 1,
            shelf_height: 0,
        }
    }

    /// Return the atlas dimensions `(width, height)`.
    #[must_use]
    pub const fn dimensions(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// Reset the packer to an empty atlas (used on full eviction or scale-factor change).
    pub fn reset(&mut self) {
        self.cursor_x = 1;
        self.cursor_y = 1;
        self.shelf_height = 0;
    }

    /// Allocate a `(tile_w, tile_h)` tile with a 1px gutter. Returns `None` if the atlas is full.
    pub fn allocate(&mut self, tile_w: u32, tile_h: u32) -> Option<AtlasAllocation> {
        if tile_w == 0 || tile_h == 0 {
            return None;
        }
        let padded_w = tile_w.checked_add(1)?;
        let padded_h = tile_h.checked_add(1)?;
        if padded_w >= self.width || padded_h >= self.height {
            return None;
        }
        if self.cursor_x.saturating_add(padded_w) > self.width {
            self.cursor_x = 1;
            self.cursor_y = self.cursor_y.saturating_add(self.shelf_height);
            self.shelf_height = 0;
        }
        if self.cursor_y.saturating_add(padded_h) > self.height {
            return None;
        }
        let alloc = AtlasAllocation {
            x: self.cursor_x,
            y: self.cursor_y,
            width: tile_w,
            height: tile_h,
        };
        self.cursor_x = self.cursor_x.saturating_add(padded_w);
        self.shelf_height = self.shelf_height.max(padded_h);
        Some(alloc)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packs_non_overlapping_tiles_and_reports_full() {
        let mut packer = ShelfAtlasPacker::new(64, 64);
        let a = packer.allocate(20, 20).expect("a fits");
        let b = packer.allocate(20, 20).expect("b fits");
        assert!(b.x > a.x + a.width);
        assert_eq!(a.y, b.y);
        let c = packer.allocate(30, 20).expect("c wraps to next shelf");
        assert!(c.y > a.y + a.height);
        assert!(packer.allocate(64, 64).is_none());
    }
}
