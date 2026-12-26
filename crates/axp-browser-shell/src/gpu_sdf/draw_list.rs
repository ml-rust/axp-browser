//! Unified GPU primitive types and [`SceneDrawList`] emitted by chrome, overlays, and internal pages.

use std::ops::Range;

/// Byte stride of [`SdfRectInstance`] (6 x `vec4<f32>` = 96 bytes).
pub const SDF_RECT_INSTANCE_STRIDE: u64 = 96;

/// Byte stride of [`GlyphQuadInstance`] (5 x `vec4<f32>` = 80 bytes).
pub const GLYPH_INSTANCE_STRIDE: u64 = 80;

/// Byte stride of [`RgbaIconQuadInstance`] (4 x `vec4<f32>` = 64 bytes).
pub const RGBA_ICON_INSTANCE_STRIDE: u64 = 64;

/// Single-pass compositing layer order: `Chrome` -> `Content` -> `Overlay`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DrawLayer {
    /// Window chrome (toolbar, sidebar, tab strip, internal page backgrounds).
    Chrome,
    /// Floating overlays (popovers, context menus, command palette, modal dialogs, toasts).
    Overlay,
}

/// Convert sRGB `[r, g, b, a]` bytes (`0..=255`) into linear RGBA floats (`0.0..=1.0`).
#[must_use]
pub fn srgb_rgba_to_linear(rgba: [u8; 4]) -> [f32; 4] {
    fn ch(v: u8) -> f32 {
        let x = f32::from(v) / 255.0;
        if x <= 0.04045 {
            x / 12.92
        } else {
            ((x + 0.055) / 1.055).powf(2.4)
        }
    }
    [
        ch(rgba[0]),
        ch(rgba[1]),
        ch(rgba[2]),
        f32::from(rgba[3]) / 255.0,
    ]
}

/// Compute theme-aware stem-darkening gamma for `R8Unorm` coverage masks.
///
/// Monochrome UI icons use neutral `1.0`. Text glyphs shift smoothly from `0.75`
/// (dark ink on light surfaces) to `1.15` (light ink on dark surfaces), matching
/// CoreText/DirectWrite optical weight in linear blending space.
#[must_use]
pub fn stem_darkening_gamma(linear_rgb: [f32; 3], is_monochrome_icon: bool) -> f32 {
    if is_monochrome_icon {
        return 1.0;
    }
    let luma =
        (0.2126 * linear_rgb[0] + 0.7152 * linear_rgb[1] + 0.0722 * linear_rgb[2]).clamp(0.0, 1.0);
    0.75 + 0.40 * luma
}

/// Physical-pixel rounded-corner clip rectangle shared by the content and video layers.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct ContentClipRect {
    /// Left X in physical pixels.
    pub x_px: f32,
    /// Top Y in physical pixels.
    pub y_px: f32,
    /// Width in physical pixels.
    pub width_px: f32,
    /// Height in physical pixels.
    pub height_px: f32,
    /// Corner radius in physical pixels.
    pub radius_px: f32,
    /// Whether SDF clipping is active.
    pub enabled: bool,
}

impl ContentClipRect {
    /// Create an active rounded-corner clip rectangle in physical pixels.
    #[must_use]
    pub const fn new(x_px: f32, y_px: f32, width_px: f32, height_px: f32, radius_px: f32) -> Self {
        Self {
            x_px,
            y_px,
            width_px,
            height_px,
            radius_px,
            enabled: true,
        }
    }

    /// Serialize to the 32-byte WGSL `ContentClipUniform` layout.
    #[must_use]
    pub fn to_le_bytes(&self) -> [u8; 32] {
        let vals = [
            self.x_px,
            self.y_px,
            self.width_px,
            self.height_px,
            self.radius_px,
            if self.enabled { 1.0_f32 } else { 0.0_f32 },
            0.0_f32,
            0.0_f32,
        ];
        let mut out = [0u8; 32];
        for (i, v) in vals.iter().enumerate() {
            out[i * 4..(i + 1) * 4].copy_from_slice(&v.to_le_bytes());
        }
        out
    }
}

/// GPU instance for an analytical SDF rounded rectangle with optional border, drop shadow,
/// and scissor clip rectangle.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SdfRectInstance {
    /// Physical-pixel bounding rectangle `[x, y, width, height]`.
    pub rect: [f32; 4],
    /// Corner radii `[top_left, top_right, bottom_right, bottom_left]` in physical pixels.
    pub radii: [f32; 4],
    /// Linear RGBA fill color `[r, g, b, a]`.
    pub fill_color: [f32; 4],
    /// Linear RGBA border color `[r, g, b, a]`.
    pub border_color: [f32; 4],
    /// Scissor clip rectangle `[x, y, width, height]` in physical pixels (`[0; 4]` = unclipped).
    pub clip_rect: [f32; 4],
    /// `[border_width_px, shadow_blur_px, shadow_spread_px, shadow_offset_y_px]`.
    pub params: [f32; 4],
}

impl SdfRectInstance {
    /// Create a filled rounded rectangle with uniform radius.
    #[must_use]
    pub const fn rounded_rect(rect: [f32; 4], radius_px: f32, fill_color: [f32; 4]) -> Self {
        Self {
            rect,
            radii: [radius_px; 4],
            fill_color,
            border_color: [0.0; 4],
            clip_rect: [0.0; 4],
            params: [0.0; 4],
        }
    }

    /// Attach a border stroke width and linear RGBA border color.
    #[must_use]
    pub const fn with_border(mut self, width_px: f32, color: [f32; 4]) -> Self {
        self.border_color = color;
        self.params[0] = width_px;
        self
    }

    /// Attach a soft elevation drop shadow (blur radius, spread, vertical offset in physical px).
    #[must_use]
    pub const fn with_shadow(mut self, blur_px: f32, spread_px: f32, offset_y_px: f32) -> Self {
        self.params[1] = blur_px;
        self.params[2] = spread_px;
        self.params[3] = offset_y_px;
        self
    }

    /// Attach a physical-pixel scissor clip rectangle.
    #[must_use]
    pub const fn with_clip(mut self, clip_rect: [f32; 4]) -> Self {
        self.clip_rect = clip_rect;
        self
    }

    /// Serialize this instance to 96 little-endian bytes without `unsafe`.
    #[must_use]
    pub fn to_le_bytes(&self) -> [u8; 96] {
        let mut out = [0u8; 96];
        let groups = [
            self.rect,
            self.radii,
            self.fill_color,
            self.border_color,
            self.clip_rect,
            self.params,
        ];
        for (g_idx, group) in groups.iter().enumerate() {
            for (i, val) in group.iter().enumerate() {
                let offset = (g_idx * 4 + i) * 4;
                out[offset..offset + 4].copy_from_slice(&val.to_le_bytes());
            }
        }
        out
    }
}

/// GPU instance for a single-channel `R8Unorm` glyph or monochrome icon quad tinted in WGSL.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GlyphQuadInstance {
    /// Destination rectangle `[x, y, width, height]` in physical pixels.
    pub dst_rect: [f32; 4],
    /// Normalized atlas UV bounds `[u0, v0, u1, v1]`.
    pub uv_rect: [f32; 4],
    /// Linear RGBA tint color `[r, g, b, a]`.
    pub color: [f32; 4],
    /// Scissor clip rectangle `[x, y, width, height]` in physical pixels (`[0; 4]` = unclipped).
    pub clip_rect: [f32; 4],
    /// `[stem_darkening_gamma, 0.0, 0.0, 0.0]`.
    pub params: [f32; 4],
}

impl GlyphQuadInstance {
    /// Construct a glyph or monochrome icon quad instance.
    #[must_use]
    pub fn new(
        dst_rect: [f32; 4],
        uv_rect: [f32; 4],
        color: [f32; 4],
        clip_rect: [f32; 4],
        is_monochrome_icon: bool,
    ) -> Self {
        let gamma = stem_darkening_gamma([color[0], color[1], color[2]], is_monochrome_icon);
        Self {
            dst_rect,
            uv_rect,
            color,
            clip_rect,
            params: [gamma, 0.0, 0.0, 0.0],
        }
    }

    /// Serialize this instance to 80 little-endian bytes without `unsafe`.
    #[must_use]
    pub fn to_le_bytes(&self) -> [u8; 80] {
        let mut out = [0u8; 80];
        let groups = [
            self.dst_rect,
            self.uv_rect,
            self.color,
            self.clip_rect,
            self.params,
        ];
        for (g_idx, group) in groups.iter().enumerate() {
            for (i, val) in group.iter().enumerate() {
                let offset = (g_idx * 4 + i) * 4;
                out[offset..offset + 4].copy_from_slice(&val.to_le_bytes());
            }
        }
        out
    }
}

/// GPU instance for a cached premultiplied `Rgba8UnormSrgb` multi-color icon/favicon quad.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RgbaIconQuadInstance {
    /// Destination rectangle `[x, y, width, height]` in physical pixels.
    pub dst_rect: [f32; 4],
    /// Normalized atlas UV bounds `[u0, v0, u1, v1]`.
    pub uv_rect: [f32; 4],
    /// Scissor clip rectangle `[x, y, width, height]` in physical pixels (`[0; 4]` = unclipped).
    pub clip_rect: [f32; 4],
    /// `[opacity, 0.0, 0.0, 0.0]`.
    pub params: [f32; 4],
}

impl RgbaIconQuadInstance {
    /// Construct a premultiplied RGBA8 icon quad instance.
    #[must_use]
    pub const fn new(
        dst_rect: [f32; 4],
        uv_rect: [f32; 4],
        clip_rect: [f32; 4],
        opacity: f32,
    ) -> Self {
        Self {
            dst_rect,
            uv_rect,
            clip_rect,
            params: [opacity, 0.0, 0.0, 0.0],
        }
    }

    /// Serialize this instance to 64 little-endian bytes without `unsafe`.
    #[must_use]
    pub fn to_le_bytes(&self) -> [u8; 64] {
        let mut out = [0u8; 64];
        let groups = [self.dst_rect, self.uv_rect, self.clip_rect, self.params];
        for (g_idx, group) in groups.iter().enumerate() {
            for (i, val) in group.iter().enumerate() {
                let offset = (g_idx * 4 + i) * 4;
                out[offset..offset + 4].copy_from_slice(&val.to_le_bytes());
            }
        }
        out
    }
}

/// Intersect two physical-pixel scissor clip rectangles (`[0.0; 4]` means unclipped).
///
/// Returns `None` when both rectangles are active and their intersection is empty.
#[must_use]
pub fn intersect_clip_rect(a: [f32; 4], b: [f32; 4]) -> Option<[f32; 4]> {
    let a_active = a[2] > 0.0 && a[3] > 0.0;
    let b_active = b[2] > 0.0 && b[3] > 0.0;
    match (a_active, b_active) {
        (false, false) => Some([0.0; 4]),
        (true, false) => Some(a),
        (false, true) => Some(b),
        (true, true) => {
            let x0 = a[0].max(b[0]);
            let y0 = a[1].max(b[1]);
            let x1 = (a[0] + a[2]).min(b[0] + b[2]);
            let y1 = (a[1] + a[3]).min(b[1] + b[3]);
            if x1 <= x0 || y1 <= y0 {
                None
            } else {
                Some([x0, y0, x1 - x0, y1 - y0])
            }
        }
    }
}

/// Contiguous instance index ranges for one back-to-front draw batch within a layer.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LayerBatch {
    /// Range of instances in `sdf_rects` to draw first.
    pub sdf_range: Range<u32>,
    /// Range of instances in `glyph_quads` to draw second.
    pub glyph_range: Range<u32>,
    /// Range of instances in `rgba_icons` to draw third.
    pub icon_range: Range<u32>,
}

impl LayerBatch {
    /// Return `true` when every range in this batch is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.sdf_range.is_empty() && self.glyph_range.is_empty() && self.icon_range.is_empty()
    }
}

/// Batched GPU instances belonging to a single compositing layer (`Chrome` or `Overlay`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LayerDrawList {
    /// Analytical SDF rounded rectangles, borders, focus rings, and drop shadows.
    pub sdf_rects: Vec<SdfRectInstance>,
    /// Single-channel `R8Unorm` glyph and monochrome icon quads.
    pub glyph_quads: Vec<GlyphQuadInstance>,
    /// Premultiplied `Rgba8UnormSrgb` multi-color icon/favicon quads.
    pub rgba_icons: Vec<RgbaIconQuadInstance>,
}

impl LayerDrawList {
    /// Clear all queued instances while retaining backing vector capacity.
    pub fn clear(&mut self) {
        self.sdf_rects.clear();
        self.glyph_quads.clear();
        self.rgba_icons.clear();
    }

    /// Return `true` when this layer contains no primitives.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.sdf_rects.is_empty() && self.glyph_quads.is_empty() && self.rgba_icons.is_empty()
    }
}

/// Unified GPU draw list emitted once per frame for single-pass compositing
/// (`ChromeLayer` -> `ContentLayer` with SDF clip -> `OverlayLayer`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SceneDrawList {
    /// Surface viewport width in physical pixels.
    pub viewport_width_px: u32,
    /// Surface viewport height in physical pixels.
    pub viewport_height_px: u32,
    /// Theme-matched linear clear color `[r, g, b, a]`.
    pub clear_color_linear: [f64; 4],
    /// Chrome and internal-page primitives rendered beneath the web content pane.
    pub chrome: LayerDrawList,
    /// Ordered back-to-front batches inside [`Self::chrome`].
    pub chrome_batches: Vec<LayerBatch>,
    /// Rounded-corner SDF clip rectangle for the web content pane and video plane.
    pub content_clip: ContentClipRect,
    /// Whether the web content pane texture should be composited in this frame.
    pub draw_content: bool,
    /// Floating overlays (popovers, context menus, dialogs, toasts) rendered above content.
    pub overlay: LayerDrawList,
    /// Ordered back-to-front batches inside [`Self::overlay`].
    pub overlay_batches: Vec<LayerBatch>,
    /// Optional active scissor clip applied automatically to subsequent pushed primitives.
    active_clip: [f32; 4],
}

impl SceneDrawList {
    /// Create a new draw list for a `(viewport_width_px, viewport_height_px)` surface.
    #[must_use]
    pub fn new(viewport_width_px: u32, viewport_height_px: u32) -> Self {
        Self {
            viewport_width_px: viewport_width_px.max(1),
            viewport_height_px: viewport_height_px.max(1),
            clear_color_linear: [0.008, 0.009, 0.012, 1.0],
            chrome: LayerDrawList::default(),
            chrome_batches: Vec::new(),
            content_clip: ContentClipRect::default(),
            draw_content: true,
            overlay: LayerDrawList::default(),
            overlay_batches: Vec::new(),
            active_clip: [0.0; 4],
        }
    }

    /// Reset all layer lists for the next frame while keeping allocated capacity.
    pub fn reset(&mut self, viewport_width_px: u32, viewport_height_px: u32) {
        self.viewport_width_px = viewport_width_px.max(1);
        self.viewport_height_px = viewport_height_px.max(1);
        self.chrome.clear();
        self.chrome_batches.clear();
        self.overlay.clear();
        self.overlay_batches.clear();
        self.content_clip = ContentClipRect::default();
        self.draw_content = true;
        self.active_clip = [0.0; 4];
    }

    /// Apply a physical-pixel scissor clip rectangle to subsequent pushed primitives.
    pub fn set_active_clip(&mut self, clip: [f32; 4]) {
        self.active_clip = clip;
    }

    /// Clear the active scissor clip rectangle.
    pub fn clear_active_clip(&mut self) {
        self.active_clip = [0.0; 4];
    }

    /// Start recording a new back-to-front batch in [`Self::chrome`].
    #[must_use]
    pub fn begin_chrome_batch(&self) -> LayerBatch {
        let s = u32::try_from(self.chrome.sdf_rects.len()).unwrap_or(u32::MAX);
        let g = u32::try_from(self.chrome.glyph_quads.len()).unwrap_or(u32::MAX);
        let i = u32::try_from(self.chrome.rgba_icons.len()).unwrap_or(u32::MAX);
        LayerBatch {
            sdf_range: s..s,
            glyph_range: g..g,
            icon_range: i..i,
        }
    }

    /// Finish a chrome batch started by [`Self::begin_chrome_batch`] and record it if non-empty.
    pub fn finish_chrome_batch(&mut self, mut batch: LayerBatch) {
        batch.sdf_range.end = u32::try_from(self.chrome.sdf_rects.len()).unwrap_or(u32::MAX);
        batch.glyph_range.end = u32::try_from(self.chrome.glyph_quads.len()).unwrap_or(u32::MAX);
        batch.icon_range.end = u32::try_from(self.chrome.rgba_icons.len()).unwrap_or(u32::MAX);
        if !batch.is_empty() {
            self.chrome_batches.push(batch);
        }
    }

    /// Start recording a new back-to-front batch in [`Self::overlay`].
    #[must_use]
    pub fn begin_overlay_batch(&self) -> LayerBatch {
        let s = u32::try_from(self.overlay.sdf_rects.len()).unwrap_or(u32::MAX);
        let g = u32::try_from(self.overlay.glyph_quads.len()).unwrap_or(u32::MAX);
        let i = u32::try_from(self.overlay.rgba_icons.len()).unwrap_or(u32::MAX);
        LayerBatch {
            sdf_range: s..s,
            glyph_range: g..g,
            icon_range: i..i,
        }
    }

    /// Finish an overlay batch started by [`Self::begin_overlay_batch`] and record it if non-empty.
    pub fn finish_overlay_batch(&mut self, mut batch: LayerBatch) {
        batch.sdf_range.end = u32::try_from(self.overlay.sdf_rects.len()).unwrap_or(u32::MAX);
        batch.glyph_range.end = u32::try_from(self.overlay.glyph_quads.len()).unwrap_or(u32::MAX);
        batch.icon_range.end = u32::try_from(self.overlay.rgba_icons.len()).unwrap_or(u32::MAX);
        if !batch.is_empty() {
            self.overlay_batches.push(batch);
        }
    }

    /// Set the theme-matched clear color from sRGB `[r, g, b]` bytes.
    pub fn set_clear_color_srgb(&mut self, rgb: [u8; 3]) {
        let lin = srgb_rgba_to_linear([rgb[0], rgb[1], rgb[2], 255]);
        self.clear_color_linear = [f64::from(lin[0]), f64::from(lin[1]), f64::from(lin[2]), 1.0];
    }

    /// Set the shared content-pane SDF rounded-corner clip rectangle.
    pub fn set_content_clip(&mut self, clip: ContentClipRect) {
        self.content_clip = clip;
    }

    /// Push an SDF rounded rectangle into `layer`.
    pub fn push_sdf_rect(&mut self, layer: DrawLayer, mut rect: SdfRectInstance) {
        let Some(clip) = intersect_clip_rect(rect.clip_rect, self.active_clip) else {
            return;
        };
        rect.clip_rect = clip;
        self.layer_mut(layer).sdf_rects.push(rect);
    }

    /// Push an `R8Unorm` glyph or monochrome icon quad into `layer`.
    pub fn push_glyph_quad(&mut self, layer: DrawLayer, mut quad: GlyphQuadInstance) {
        let Some(clip) = intersect_clip_rect(quad.clip_rect, self.active_clip) else {
            return;
        };
        quad.clip_rect = clip;
        self.layer_mut(layer).glyph_quads.push(quad);
    }

    /// Push a premultiplied `Rgba8UnormSrgb` icon quad into `layer`.
    pub fn push_rgba_icon(&mut self, layer: DrawLayer, mut quad: RgbaIconQuadInstance) {
        let Some(clip) = intersect_clip_rect(quad.clip_rect, self.active_clip) else {
            return;
        };
        quad.clip_rect = clip;
        self.layer_mut(layer).rgba_icons.push(quad);
    }

    /// Total GPU instance count across both chrome and overlay layers.
    #[must_use]
    pub fn total_instances(&self) -> usize {
        self.chrome.sdf_rects.len()
            + self.chrome.glyph_quads.len()
            + self.chrome.rgba_icons.len()
            + self.overlay.sdf_rects.len()
            + self.overlay.glyph_quads.len()
            + self.overlay.rgba_icons.len()
    }

    fn layer_mut(&mut self, layer: DrawLayer) -> &mut LayerDrawList {
        match layer {
            DrawLayer::Chrome => &mut self.chrome,
            DrawLayer::Overlay => &mut self.overlay,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn instance_serialization_matches_declared_strides() {
        let rect =
            SdfRectInstance::rounded_rect([10.0, 20.0, 100.0, 40.0], 8.0, [0.1, 0.2, 0.3, 1.0])
                .with_border(1.5, [0.8, 0.8, 0.8, 1.0])
                .with_shadow(12.0, 2.0, 4.0);
        assert_eq!(rect.to_le_bytes().len() as u64, SDF_RECT_INSTANCE_STRIDE);

        let glyph = GlyphQuadInstance::new(
            [12.0, 24.0, 8.0, 14.0],
            [0.0, 0.0, 0.1, 0.1],
            [1.0, 1.0, 1.0, 1.0],
            [0.0; 4],
            false,
        );
        assert_eq!(glyph.to_le_bytes().len() as u64, GLYPH_INSTANCE_STRIDE);
        assert!((glyph.params[0] - 1.15).abs() < 1e-4);

        let icon =
            RgbaIconQuadInstance::new([0.0, 0.0, 16.0, 16.0], [0.0, 0.0, 1.0, 1.0], [0.0; 4], 0.9);
        assert_eq!(icon.to_le_bytes().len() as u64, RGBA_ICON_INSTANCE_STRIDE);
    }

    #[test]
    fn stem_darkening_gamma_adapts_for_light_dark_and_icons() {
        assert!((stem_darkening_gamma([0.0, 0.0, 0.0], false) - 0.75).abs() < 1e-4);
        assert!((stem_darkening_gamma([1.0, 1.0, 1.0], false) - 1.15).abs() < 1e-4);
        assert!((stem_darkening_gamma([0.0, 0.0, 0.0], true) - 1.0).abs() < 1e-4);
    }

    #[test]
    fn overlay_batches_track_separate_ranges_in_order() {
        let mut scene = SceneDrawList::new(1280, 800);
        let b1 = scene.begin_overlay_batch();
        scene.push_sdf_rect(
            DrawLayer::Overlay,
            SdfRectInstance::rounded_rect([0.0, 0.0, 100.0, 40.0], 8.0, [0.1; 4]),
        );
        scene.push_glyph_quad(
            DrawLayer::Overlay,
            GlyphQuadInstance::new(
                [10.0, 10.0, 8.0, 12.0],
                [0.0, 0.0, 1.0, 1.0],
                [1.0; 4],
                [0.0; 4],
                false,
            ),
        );
        scene.finish_overlay_batch(b1);

        let b2 = scene.begin_overlay_batch();
        scene.push_sdf_rect(
            DrawLayer::Overlay,
            SdfRectInstance::rounded_rect([20.0, 20.0, 200.0, 120.0], 10.0, [0.2; 4]),
        );
        scene.finish_overlay_batch(b2);

        assert_eq!(scene.overlay_batches.len(), 2);
        assert_eq!(scene.overlay_batches[0].sdf_range, 0..1);
        assert_eq!(scene.overlay_batches[0].glyph_range, 0..1);
        assert_eq!(scene.overlay_batches[1].sdf_range, 1..2);
        assert_eq!(scene.overlay_batches[1].glyph_range, 1..1);
    }

    #[test]
    fn active_clip_intersects_and_culls_disjoint_primitives() {
        let mut scene = SceneDrawList::new(1280, 800);
        scene.set_active_clip([100.0, 56.0, 800.0, 600.0]);
        scene.push_glyph_quad(
            DrawLayer::Chrome,
            GlyphQuadInstance::new(
                [120.0, 40.0, 50.0, 20.0],
                [0.0, 0.0, 1.0, 1.0],
                [1.0; 4],
                [120.0, 20.0, 50.0, 20.0],
                false,
            ),
        );
        assert!(scene.chrome.glyph_quads.is_empty());

        scene.push_glyph_quad(
            DrawLayer::Chrome,
            GlyphQuadInstance::new(
                [120.0, 60.0, 50.0, 20.0],
                [0.0, 0.0, 1.0, 1.0],
                [1.0; 4],
                [80.0, 40.0, 100.0, 100.0],
                false,
            ),
        );
        assert_eq!(scene.chrome.glyph_quads.len(), 1);
        assert_eq!(
            scene.chrome.glyph_quads[0].clip_rect,
            [100.0, 56.0, 80.0, 84.0]
        );
    }
}
