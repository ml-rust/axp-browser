//! Retained `rendr` layer-tree compositor and damage-tracking bridge for shell chrome and web panes.

use std::sync::Arc;

use rendr::{
    ColorRgba, CompositeStats, CpuCompositor, DEFAULT_TILE_SIZE, DamageTracker, Layer,
    LayerContent, LayerId, LayerTree, RectF, SurfaceBuffer,
};

use crate::error::ShellError;
use crate::shell::layout::{PixelRect, ShellLayout};
use crate::tokens::ThemeTokens;

/// Layer identifier reserved for the window background chrome surface.
pub const ROOT_LAYER_ID: LayerId = LayerId(1);
/// Layer identifier reserved for the top toolbar / omnibox band.
pub const TOOLBAR_LAYER_ID: LayerId = LayerId(2);
/// Layer identifier reserved for the active web content pane.
pub const WEB_PANE_LAYER_ID: LayerId = LayerId(3);

const MAX_SURFACE_DIM: u32 = 8_192;

/// Retained shell compositor pairing `rendr::LayerTree`, `rendr::DamageTracker`, and `rendr::CpuCompositor`.
pub struct RendrShellCompositor {
    tree: LayerTree,
    damage: DamageTracker,
    compositor: CpuCompositor,
    surface: SurfaceBuffer,
    width: u32,
    height: u32,
    last_dirty_tiles: usize,
    last_scene_hash: Option<u64>,
    last_frame_key: Option<(u64, u64)>,
}

impl RendrShellCompositor {
    /// Create a retained compositor sized to `layout` using the supplied chrome `tokens`.
    pub fn new(layout: &ShellLayout, tokens: &ThemeTokens) -> Result<Self, ShellError> {
        let width = layout.window_w.clamp(1, MAX_SURFACE_DIM);
        let height = layout.window_h.clamp(1, MAX_SURFACE_DIM);
        let mut tree = LayerTree::new();
        let mut damage = DamageTracker::new();

        let root_rect = RectF::new(0.0, 0.0, width as f32, height as f32);
        let bg = ColorRgba::from_srgb_u8(tokens.shell);
        let toolbar_bg = ColorRgba::from_srgb_u8(tokens.panel);
        let canvas_bg = ColorRgba::from_srgb_u8(tokens.canvas);

        tree.insert(Layer::new(
            ROOT_LAYER_ID,
            root_rect,
            LayerContent::SolidColor(bg),
        ))
        .map_err(|err| ShellError::Surface(err.to_string()))?;
        tree.set_root(ROOT_LAYER_ID)
            .map_err(|err| ShellError::Surface(err.to_string()))?;

        let toolbar_rect = pixel_to_rect_f(layout.omnibox);
        tree.insert_with_parent(
            ROOT_LAYER_ID,
            Layer::new(
                TOOLBAR_LAYER_ID,
                toolbar_rect,
                LayerContent::SolidColor(toolbar_bg),
            ),
        )
        .map_err(|err| ShellError::Surface(err.to_string()))?;

        let pane_rect = pixel_to_rect_f(layout.content);
        tree.insert_with_parent(
            ROOT_LAYER_ID,
            Layer::new(
                WEB_PANE_LAYER_ID,
                pane_rect,
                LayerContent::SolidColor(canvas_bg),
            ),
        )
        .map_err(|err| ShellError::Surface(err.to_string()))?;

        damage.mark_rect(root_rect);

        let compositor = CpuCompositor::new(DEFAULT_TILE_SIZE)
            .map_err(|err| ShellError::Surface(err.to_string()))?;
        let surface = SurfaceBuffer::new_u8_srgb(width, height)
            .map_err(|err| ShellError::Surface(err.to_string()))?;

        Ok(Self {
            tree,
            damage,
            compositor,
            surface,
            width,
            height,
            last_dirty_tiles: 0,
            last_scene_hash: None,
            last_frame_key: None,
        })
    }

    /// Update layers when layout, theme tokens, or web-pane generation changes and composite.
    ///
    /// Checks `(meta_hash, web_pane_generation)` before hashing any web-pane pixel bytes.
    pub fn sync_frame_with_generation(
        &mut self,
        layout: &ShellLayout,
        tokens: &ThemeTokens,
        web_pane: Option<(u32, u32, &[u8])>,
        web_pane_generation: u64,
    ) -> Result<CompositeStats, ShellError> {
        let width = layout.window_w.clamp(1, MAX_SURFACE_DIM);
        let height = layout.window_h.clamp(1, MAX_SURFACE_DIM);
        if width != self.width || height != self.height {
            *self = Self::new(layout, tokens)?;
        }
        let meta_hash = compute_scene_meta_hash(layout, tokens, web_pane);
        let key = (meta_hash, web_pane_generation);
        if self.last_frame_key == Some(key) {
            return self.composite_frame();
        }
        let stats = self.apply_scene_and_composite(layout, tokens, web_pane)?;
        self.last_frame_key = Some(key);
        self.last_scene_hash = None;
        Ok(stats)
    }

    /// Update layers when layout, theme tokens, or web-pane bytes change and composite dirty tiles.
    ///
    /// Skips layer mutations and redraws when the scene is static (`dirty_tiles == 0`).
    pub fn sync_frame(
        &mut self,
        layout: &ShellLayout,
        tokens: &ThemeTokens,
        web_pane: Option<(u32, u32, &[u8])>,
    ) -> Result<CompositeStats, ShellError> {
        let width = layout.window_w.clamp(1, MAX_SURFACE_DIM);
        let height = layout.window_h.clamp(1, MAX_SURFACE_DIM);
        if width != self.width || height != self.height {
            *self = Self::new(layout, tokens)?;
        }
        let hash = compute_scene_hash(layout, tokens, web_pane);
        if self.last_scene_hash == Some(hash) {
            return self.composite_frame();
        }
        let stats = self.apply_scene_and_composite(layout, tokens, web_pane)?;
        self.last_scene_hash = Some(hash);
        self.last_frame_key = None;
        Ok(stats)
    }

    fn apply_scene_and_composite(
        &mut self,
        layout: &ShellLayout,
        tokens: &ThemeTokens,
        web_pane: Option<(u32, u32, &[u8])>,
    ) -> Result<CompositeStats, ShellError> {
        let width = layout.window_w.clamp(1, MAX_SURFACE_DIM);
        let height = layout.window_h.clamp(1, MAX_SURFACE_DIM);
        let root_rect = RectF::new(0.0, 0.0, width as f32, height as f32);
        let toolbar_rect = pixel_to_rect_f(layout.omnibox);
        let pane_rect = pixel_to_rect_f(layout.content);
        self.tree
            .update_bounds(ROOT_LAYER_ID, root_rect)
            .map_err(|err| ShellError::Surface(err.to_string()))?;
        self.tree
            .update_content(
                ROOT_LAYER_ID,
                LayerContent::SolidColor(ColorRgba::from_srgb_u8(tokens.shell)),
            )
            .map_err(|err| ShellError::Surface(err.to_string()))?;
        self.tree
            .update_bounds(TOOLBAR_LAYER_ID, toolbar_rect)
            .map_err(|err| ShellError::Surface(err.to_string()))?;
        self.tree
            .update_content(
                TOOLBAR_LAYER_ID,
                LayerContent::SolidColor(ColorRgba::from_srgb_u8(tokens.panel)),
            )
            .map_err(|err| ShellError::Surface(err.to_string()))?;
        self.tree
            .update_bounds(WEB_PANE_LAYER_ID, pane_rect)
            .map_err(|err| ShellError::Surface(err.to_string()))?;
        self.damage.mark_rect(root_rect);
        if let Some((pw, ph, rgba)) = web_pane {
            let pane = PixelRect {
                x: layout.content.x,
                y: layout.content.y,
                width: pw,
                height: ph,
            };
            self.update_web_pane_rgba(pane, Arc::from(rgba))?;
        } else {
            let content = LayerContent::SolidColor(ColorRgba::from_srgb_u8(tokens.canvas));
            self.tree
                .update_content(WEB_PANE_LAYER_ID, content)
                .map_err(|err| ShellError::Surface(err.to_string()))?;
            self.damage.mark_rect(pane_rect);
        }
        self.composite_frame()
    }

    /// Return the dirty tile count produced by the most recent composite call.
    #[must_use]
    pub fn last_dirty_tiles(&self) -> usize {
        self.last_dirty_tiles
    }

    /// Replace the web pane layer with an RGBA8 image buffer and record its dirty bounds.
    pub fn update_web_pane_rgba(
        &mut self,
        pane: PixelRect,
        rgba: Arc<[u8]>,
    ) -> Result<(), ShellError> {
        if pane.width == 0 || pane.height == 0 {
            return Err(ShellError::Surface(format!(
                "web pane dimensions must be non-zero, got {}x{}",
                pane.width, pane.height
            )));
        }
        let expected = (pane.width as usize)
            .checked_mul(pane.height as usize)
            .and_then(|n| n.checked_mul(4));
        if expected != Some(rgba.len()) {
            return Err(ShellError::Surface(format!(
                "web pane RGBA buffer length {} does not match {}x{}x4",
                rgba.len(),
                pane.width,
                pane.height
            )));
        }
        let content = LayerContent::ImageRgba {
            width: pane.width,
            height: pane.height,
            pixels: rgba,
        };
        self.tree
            .update_content(WEB_PANE_LAYER_ID, content)
            .map_err(|err| ShellError::Surface(err.to_string()))?;
        self.damage.mark_rect(pixel_to_rect_f(pane));
        Ok(())
    }

    /// Composite pending dirty regions into the retained CPU surface buffer.
    ///
    /// Returns `dirty_tiles == 0` and `layers_drawn == 0` when the scene is static.
    pub fn composite_frame(&mut self) -> Result<CompositeStats, ShellError> {
        let stats = self
            .compositor
            .composite(&mut self.tree, &mut self.surface)
            .map_err(|err| ShellError::Surface(err.to_string()))?;
        self.last_dirty_tiles = stats.dirty_tiles;
        self.damage.clear();
        Ok(stats)
    }

    /// Borrow currently pending dirty rectangles tracked by `rendr::DamageTracker`.
    #[must_use]
    pub fn pending_damage(&self) -> &[RectF] {
        self.damage.dirty_rects()
    }

    /// Borrow the underlying retained `rendr::LayerTree`.
    #[must_use]
    pub fn layer_tree(&self) -> &LayerTree {
        &self.tree
    }

    /// Borrow the composited `rendr::SurfaceBuffer`.
    #[must_use]
    pub fn surface(&self) -> &SurfaceBuffer {
        &self.surface
    }
}

fn compute_scene_meta_hash(
    layout: &ShellLayout,
    tokens: &ThemeTokens,
    web_pane: Option<(u32, u32, &[u8])>,
) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mut mix = |bytes: &[u8]| {
        for &b in bytes {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
    };
    mix(&layout.window_w.to_le_bytes());
    mix(&layout.window_h.to_le_bytes());
    mix(&layout.omnibox.x.to_le_bytes());
    mix(&layout.omnibox.y.to_le_bytes());
    mix(&layout.omnibox.width.to_le_bytes());
    mix(&layout.omnibox.height.to_le_bytes());
    mix(&layout.content.x.to_le_bytes());
    mix(&layout.content.y.to_le_bytes());
    mix(&layout.content.width.to_le_bytes());
    mix(&layout.content.height.to_le_bytes());
    mix(&tokens.shell);
    mix(&tokens.panel);
    mix(&tokens.canvas);
    match web_pane {
        Some((pw, ph, rgba)) => {
            mix(&[1]);
            mix(&pw.to_le_bytes());
            mix(&ph.to_le_bytes());
            mix(&(rgba.len() as u64).to_le_bytes());
        }
        None => mix(&[0]),
    }
    h
}

fn compute_scene_hash(
    layout: &ShellLayout,
    tokens: &ThemeTokens,
    web_pane: Option<(u32, u32, &[u8])>,
) -> u64 {
    let mut h = compute_scene_meta_hash(layout, tokens, web_pane);
    if let Some((_, _, rgba)) = web_pane {
        for &b in rgba {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
    }
    h
}

/// Return whether a GPU texture upload is needed after syncing the retained compositor.
///
/// Uploads are required on the first frame, after a surface resize, or when `dirty_tiles > 0`.
#[must_use]
pub fn should_upload_frame(
    is_first_frame: bool,
    surface_resized: bool,
    dirty_tiles: usize,
) -> bool {
    is_first_frame || surface_resized || dirty_tiles > 0
}

fn pixel_to_rect_f(rect: PixelRect) -> RectF {
    RectF::new(
        rect.x as f32,
        rect.y as f32,
        rect.width as f32,
        rect.height as f32,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{ShellState, ThemeMode};
    use crate::shell::layout::compute_shell_layout;
    use crate::tokens::tokens_for_theme;

    #[test]
    fn skips_upload_when_dirty_tiles_zero_and_uploads_on_damage() {
        let state = ShellState::new("default", Some("about:blank"));
        let layout = compute_shell_layout(&state, 320, 240);
        let tokens = tokens_for_theme(ThemeMode::Dark);
        let mut rc = RendrShellCompositor::new(&layout, &tokens).expect("init compositor");

        let pane_w = layout.content.width.max(1);
        let pane_h = layout.content.height.max(1);
        let mut pixels = vec![128u8; (pane_w * pane_h * 4) as usize];

        let first = rc
            .sync_frame_with_generation(&layout, &tokens, Some((pane_w, pane_h, &pixels)), 1)
            .expect("first sync");
        assert!(first.dirty_tiles > 0);
        assert!(should_upload_frame(true, false, first.dirty_tiles));
        assert!(should_upload_frame(false, false, first.dirty_tiles));

        let unchanged = rc
            .sync_frame_with_generation(&layout, &tokens, Some((pane_w, pane_h, &pixels)), 1)
            .expect("unchanged sync");
        assert_eq!(unchanged.dirty_tiles, 0);
        assert!(!should_upload_frame(false, false, unchanged.dirty_tiles));
        assert!(should_upload_frame(true, false, unchanged.dirty_tiles));
        assert!(should_upload_frame(false, true, unchanged.dirty_tiles));

        pixels[0] = 255;
        let damaged = rc
            .sync_frame_with_generation(&layout, &tokens, Some((pane_w, pane_h, &pixels)), 2)
            .expect("damaged sync");
        assert!(damaged.dirty_tiles > 0);
        assert!(should_upload_frame(false, false, damaged.dirty_tiles));
    }
}
