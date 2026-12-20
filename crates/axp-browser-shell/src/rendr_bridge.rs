//! Retained `rendr` layer-tree compositor and damage-tracking bridge for shell chrome and web panes.

use std::sync::Arc;

use rendr::{
    ColorRgba, CompositeStats, CpuCompositor, DEFAULT_TILE_SIZE, DamageTracker, Layer,
    LayerContent, LayerId, LayerTree, RectF, SurfaceBuffer,
};

use crate::chrome::{ChromeLayout, PixelRect};
use crate::error::ShellError;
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
}

impl RendrShellCompositor {
    /// Create a retained compositor sized to `layout` using the supplied chrome `tokens`.
    pub fn new(layout: &ChromeLayout, tokens: &ThemeTokens) -> Result<Self, ShellError> {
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
        })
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

fn pixel_to_rect_f(rect: PixelRect) -> RectF {
    RectF::new(
        rect.x as f32,
        rect.y as f32,
        rect.width as f32,
        rect.height as f32,
    )
}
