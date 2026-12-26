//! GPU `R8Unorm` glyph & monochrome icon atlas emitter feeding [`SceneDrawList`].

use skrifa::instance::{LocationRef, Size};
use skrifa::outline::{DrawSettings, HintingInstance, HintingOptions, OutlinePen};
use skrifa::{FontRef, GlyphId, MetadataProvider};
use vello_cpu::color::{AlphaColor, Srgb};
use vello_cpu::kurbo::{Affine, BezPath, Cap, Join, Shape, Stroke};
use vello_cpu::peniko::ImageAlphaType;
use vello_cpu::{Pixmap, RasterizerSettings, RenderContext, Resources, TargetInit};

use crate::shell::font_vector::UiFont;
use crate::shell::icons::UiIcon;
use crate::shell::vector::VectorPainter;

use super::context::GpuSharedContext;
use super::draw_list::{
    DrawLayer, GlyphQuadInstance, RgbaIconQuadInstance, SceneDrawList, intersect_clip_rect,
    srgb_rgba_to_linear,
};
use super::icon_atlas::RgbaIconKey;
use super::sdf_recorder::{RecordedBrandLogo, RecordedIcon};
use super::text_cache::{
    ChromeGlyphAtlas, GlyphAtlasEntry, GlyphAtlasKey, MAX_SHAPED_RUN_GLYPHS, ShapedRunCacheEntry,
    ShapedRunKey,
};

/// Font namespace ID reserved for monochrome UI icons in [`ChromeGlyphAtlas`].
const MONOCHROME_ICON_FONT_ID: u32 = 2;
/// Stable icon ID reserved for the 6-gradient Browsr brand mark in [`super::RgbaIconAtlas`].
const BROWSR_LOGO_ICON_ID: u64 = 0x4252_4F57_5352_0001;
/// Logical viewBox edge length for Lucide icons.
const ICON_VIEWBOX: f64 = 24.0;

struct GlyphPen<'a> {
    path: &'a mut BezPath,
    ox: f64,
    oy: f64,
}

impl OutlinePen for GlyphPen<'_> {
    fn move_to(&mut self, x: f32, y: f32) {
        self.path
            .move_to((self.ox + f64::from(x), self.oy - f64::from(y)));
    }

    fn line_to(&mut self, x: f32, y: f32) {
        self.path
            .line_to((self.ox + f64::from(x), self.oy - f64::from(y)));
    }

    fn quad_to(&mut self, cx0: f32, cy0: f32, x: f32, y: f32) {
        self.path.quad_to(
            (self.ox + f64::from(cx0), self.oy - f64::from(cy0)),
            (self.ox + f64::from(x), self.oy - f64::from(y)),
        );
    }

    fn curve_to(&mut self, cx0: f32, cy0: f32, cx1: f32, cy1: f32, x: f32, y: f32) {
        self.path.curve_to(
            (self.ox + f64::from(cx0), self.oy - f64::from(cy0)),
            (self.ox + f64::from(cx1), self.oy - f64::from(cy1)),
            (self.ox + f64::from(x), self.oy - f64::from(y)),
        );
    }

    fn close(&mut self) {
        self.path.close_path();
    }
}

fn quantize_q16(val: f32) -> u32 {
    if !val.is_finite() || val <= 0.0 {
        return 1 << 16;
    }
    (val.clamp(0.25, 256.0) * 65536.0).round() as u32
}

/// Flush all SDF rects, monochrome icons, and brand logos from `painter` into `scene`.
pub(crate) fn flush_vector_recorder_to_scene(
    painter: VectorPainter,
    scene: &mut SceneDrawList,
    layer: DrawLayer,
    shared_gpu: &GpuSharedContext,
    scale: f32,
) {
    flush_vector_recorder_to_scene_clipped(painter, scene, layer, shared_gpu, scale, [0.0; 4]);
}

/// Flush all SDF rects, monochrome icons, and brand logos from `painter` into `scene`
/// clipped to physical-pixel `clip_rect` (`[0.0; 4]` = unclipped).
pub(crate) fn flush_vector_recorder_to_scene_clipped(
    painter: VectorPainter,
    scene: &mut SceneDrawList,
    layer: DrawLayer,
    shared_gpu: &GpuSharedContext,
    scale: f32,
    clip_rect: [f32; 4],
) {
    let Some(rec) = painter.into_sdf_recorder() else {
        return;
    };
    let rec_clip = rec.clip_rect();
    let Some(effective_clip) = intersect_clip_rect(rec_clip, clip_rect) else {
        return;
    };
    let (rects, icons, logos) = rec.into_parts();
    for mut rect in rects {
        let Some(merged) = intersect_clip_rect(rect.clip_rect, effective_clip) else {
            continue;
        };
        rect.clip_rect = merged;
        scene.push_sdf_rect(layer, rect);
    }
    for icon in icons {
        emit_recorded_icon_gpu(scene, layer, shared_gpu, icon, scale, effective_clip);
    }
    for logo in logos {
        emit_recorded_brand_logo_gpu(scene, layer, shared_gpu, logo, scale, effective_clip);
    }
}

/// Emit the multi-color Browsr brand logo through the shared `Rgba8UnormSrgb` icon atlas.
fn emit_recorded_brand_logo_gpu(
    scene: &mut SceneDrawList,
    layer: DrawLayer,
    shared_gpu: &GpuSharedContext,
    logo: RecordedBrandLogo,
    scale: f32,
    clip_rect: [f32; 4],
) {
    if logo.size <= 0.0 || !logo.size.is_finite() {
        return;
    }
    let tile_dim = (logo.size.ceil() as u32).saturating_add(4).clamp(4, 256);
    let key = RgbaIconKey {
        icon_id: BROWSR_LOGO_ICON_ID,
        size_q16: quantize_q16(logo.size as f32),
        scale_q16: quantize_q16(scale),
    };
    let mut atlas = shared_gpu
        .rgba_icon_atlas()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let entry = match atlas.get(&key) {
        Some(hit) => hit,
        None => {
            let premul =
                crate::shell::icons::rasterize_browsr_logo_premul_rgba(tile_dim, logo.size);
            let Some(inserted) =
                atlas.insert_premul_rgba(shared_gpu.queue(), key, tile_dim, tile_dim, &premul)
            else {
                return;
            };
            inserted
        }
    };
    drop(atlas);

    let half = tile_dim as f32 * 0.5;
    let dst = [
        (logo.cx as f32 - half).round(),
        (logo.cy as f32 - half).round(),
        tile_dim as f32,
        tile_dim as f32,
    ];
    scene.push_rgba_icon(
        layer,
        RgbaIconQuadInstance::new(dst, entry.uv_rect, clip_rect, 1.0),
    );
}

/// Emit a monochrome Lucide [`UiIcon`] through the shared `R8Unorm` [`ChromeGlyphAtlas`].
pub(crate) fn emit_recorded_icon_gpu(
    scene: &mut SceneDrawList,
    layer: DrawLayer,
    shared_gpu: &GpuSharedContext,
    rec: RecordedIcon,
    scale: f32,
    clip_rect: [f32; 4],
) {
    if rec.size <= 0.0 || rec.stroke_w <= 0.0 || rec.color[3] == 0 {
        return;
    }
    let tile_dim = (rec.size.ceil() as u32).saturating_add(4).clamp(4, 128);
    let key = GlyphAtlasKey {
        font_id: MONOCHROME_ICON_FONT_ID,
        glyph_id: rec.icon as u32,
        size_q16: quantize_q16(rec.size as f32),
        scale_q16: quantize_q16(scale),
        subpixel_bin: 0,
    };
    let mut atlas = shared_gpu
        .glyph_atlas()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let entry = match atlas.get(&key) {
        Some(hit) => hit,
        None => {
            let mask = rasterize_icon_r8(rec.icon, tile_dim, rec.size, rec.stroke_w);
            let Some(inserted) = atlas.insert_r8_mask(
                shared_gpu.queue(),
                key,
                tile_dim,
                tile_dim,
                &mask,
                0.0,
                0.0,
                tile_dim as f32,
            ) else {
                return;
            };
            inserted
        }
    };
    drop(atlas);

    let half = tile_dim as f32 * 0.5;
    let dst = [
        (rec.cx as f32 - half).round(),
        (rec.cy as f32 - half).round(),
        tile_dim as f32,
        tile_dim as f32,
    ];
    let quad = GlyphQuadInstance::new(
        dst,
        entry.uv_rect,
        srgb_rgba_to_linear(rec.color),
        clip_rect,
        true,
    );
    scene.push_glyph_quad(layer, quad);
}

fn rasterize_icon_r8(icon: UiIcon, tile_dim: u32, size_px: f64, stroke_w: f64) -> Vec<u8> {
    let dim_u16 = u16::try_from(tile_dim).unwrap_or(64);
    let mut path = crate::shell::icons::icon_path(icon);
    let scale = size_px / ICON_VIEWBOX;
    let half_vb = ICON_VIEWBOX * 0.5;
    let center = f64::from(tile_dim) * 0.5;
    let xform = Affine::translate((center, center))
        * Affine::scale(scale)
        * Affine::translate((-half_vb, -half_vb));
    path.apply_affine(xform);

    let mut ctx = RenderContext::new(dim_u16, dim_u16);
    ctx.set_paint(AlphaColor::<Srgb>::from_rgba8(255, 255, 255, 255));
    ctx.set_stroke(
        Stroke::new(stroke_w * scale)
            .with_caps(Cap::Round)
            .with_join(Join::Round),
    );
    ctx.stroke_path(&path);
    ctx.flush();
    let mut target = Pixmap::new(dim_u16, dim_u16);
    let mut resources = Resources::new();
    ctx.render_with(
        &mut target,
        &mut resources,
        RasterizerSettings {
            target_init: TargetInit::Clear(AlphaColor::TRANSPARENT),
            ..Default::default()
        },
    );
    rgba_alpha_to_r8(&target.take_rgba8(ImageAlphaType::Alpha))
}

fn rgba_alpha_to_r8(rgba: &[u8]) -> Vec<u8> {
    let mut r8 = Vec::with_capacity(rgba.len() / 4);
    for px in rgba.as_chunks::<4>().0 {
        r8.push(px[3]);
    }
    r8
}

/// Emit a shaped text run into `scene` backed by the shared `ChromeTextCache` and `R8Unorm`
/// [`ChromeGlyphAtlas`] (zero full-frame CPU rasterization).
#[allow(clippy::too_many_arguments)]
pub(crate) fn emit_text_run_gpu(
    scene: &mut SceneDrawList,
    layer: DrawLayer,
    shared_gpu: &GpuSharedContext,
    x_px: u32,
    y_px: u32,
    max_w_px: u32,
    font_px: f32,
    font: UiFont,
    color_srgb: [u8; 4],
    text: &str,
    scale: f32,
) {
    emit_text_run_gpu_clipped(
        scene, layer, shared_gpu, x_px, y_px, max_w_px, font_px, font, color_srgb, text, scale,
        [0.0; 4],
    );
}

/// Emit a shaped text run clipped to physical-pixel `outer_clip` (`[0.0; 4]` = unclipped).
#[allow(clippy::too_many_arguments)]
pub(crate) fn emit_text_run_gpu_clipped(
    scene: &mut SceneDrawList,
    layer: DrawLayer,
    shared_gpu: &GpuSharedContext,
    x_px: u32,
    y_px: u32,
    max_w_px: u32,
    font_px: f32,
    font: UiFont,
    color_srgb: [u8; 4],
    text: &str,
    scale: f32,
    outer_clip: [f32; 4],
) {
    if text.is_empty() || max_w_px == 0 || color_srgb[3] == 0 {
        return;
    }
    let Some(font_ref) = font.font_ref() else {
        return;
    };
    let px = if font_px.is_finite() && font_px > 0.0 {
        font_px.clamp(4.0, 128.0)
    } else {
        11.0
    };
    let size_q16 = quantize_q16(px);
    let scale_q16 = quantize_q16(scale);
    let run_key = ShapedRunKey {
        text: text.to_owned(),
        font_id: font.font_id(),
        size_q16,
        scale_q16,
        max_width_px: max_w_px,
    };

    let cached_glyphs = {
        let mut cache = shared_gpu
            .text_cache()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        cache.get(&run_key).map(|entry| entry.glyphs.clone())
    };
    let shaped = match cached_glyphs {
        Some(glyphs) => glyphs,
        None => {
            let entry = shape_text_run(&font_ref, font, px, size_q16, scale_q16, max_w_px, text);
            let glyphs = entry.glyphs.clone();
            let mut cache = shared_gpu
                .text_cache()
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            cache.insert(run_key, entry);
            glyphs
        }
    };

    let linear = srgb_rgba_to_linear(color_srgb);
    let run_clip = [
        x_px as f32,
        y_px as f32,
        max_w_px as f32,
        (px * 1.6).ceil().max(16.0),
    ];
    let Some(clip_rect) = intersect_clip_rect(run_clip, outer_clip) else {
        return;
    };
    let mut atlas = shared_gpu
        .glyph_atlas()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    for (gkey, gx, gy) in shaped {
        let entry = match atlas.get(&gkey) {
            Some(hit) => hit,
            None => match rasterize_and_upload_glyph(
                &mut atlas,
                shared_gpu.queue(),
                &font_ref,
                font,
                px,
                gkey,
            ) {
                Some(inserted) => inserted,
                None => continue,
            },
        };
        let dst = [
            (x_px as f32 + gx + entry.bearing_x).round(),
            (y_px as f32 + gy + entry.bearing_y).round(),
            entry.alloc.width as f32,
            entry.alloc.height as f32,
        ];
        scene.push_glyph_quad(
            layer,
            GlyphQuadInstance::new(dst, entry.uv_rect, linear, clip_rect, false),
        );
    }
}

fn shape_text_run(
    font_ref: &FontRef<'_>,
    font: UiFont,
    px: f32,
    size_q16: u32,
    scale_q16: u32,
    max_w_px: u32,
    text: &str,
) -> ShapedRunCacheEntry {
    let size = Size::new(px);
    let loc_owned = font.location_for(font_ref, px);
    let location = LocationRef::from(&loc_owned);
    let metrics = font_ref.metrics(size, location);
    let ascent = if metrics.ascent.is_finite() && metrics.ascent > 0.0 {
        metrics.ascent
    } else {
        px * 0.80
    };
    let charmap = font_ref.charmap();
    let gmetrics = font_ref.glyph_metrics(size, location);
    let fallback_adv = px * 0.55;
    let max_x = max_w_px as f32;

    let mut glyphs = Vec::with_capacity(text.len().min(MAX_SHAPED_RUN_GLYPHS));
    let mut pen_x = 0.0_f32;
    for ch in text.chars().take(MAX_SHAPED_RUN_GLYPHS) {
        if pen_x >= max_x {
            break;
        }
        if ch == '\n' || ch == '\r' {
            continue;
        }
        if let Some(gid) = charmap.map(ch) {
            let adv = gmetrics
                .advance_width(gid)
                .filter(|v| v.is_finite() && *v >= 0.0)
                .unwrap_or(fallback_adv);
            if !ch.is_whitespace() {
                let gkey = GlyphAtlasKey {
                    font_id: font.font_id(),
                    glyph_id: gid.to_u32(),
                    size_q16,
                    scale_q16,
                    subpixel_bin: 0,
                };
                glyphs.push((gkey, pen_x, ascent));
            }
            pen_x += adv;
        } else {
            pen_x += fallback_adv;
        }
    }
    let approx_bytes = text.len().saturating_add(glyphs.len() * 32);
    ShapedRunCacheEntry {
        glyphs,
        advance_width_px: pen_x,
        approx_bytes,
    }
}

fn rasterize_and_upload_glyph(
    atlas: &mut ChromeGlyphAtlas,
    queue: &wgpu::Queue,
    font_ref: &FontRef<'_>,
    font: UiFont,
    px: f32,
    key: GlyphAtlasKey,
) -> Option<GlyphAtlasEntry> {
    let size = Size::new(px);
    let loc_owned = font.location_for(font_ref, px);
    let location = LocationRef::from(&loc_owned);
    let outlines = font_ref.outline_glyphs();
    let gid = GlyphId::new(key.glyph_id);
    let glyph = outlines.get(gid)?;
    let hinting = HintingInstance::new(&outlines, size, location, HintingOptions::default()).ok();

    let mut path = BezPath::new();
    let mut pen = GlyphPen {
        path: &mut path,
        ox: 0.0,
        oy: 0.0,
    };
    let settings = match &hinting {
        Some(h) => DrawSettings::hinted(h, false),
        None => DrawSettings::unhinted(size, location),
    };
    glyph.draw(settings, &mut pen).ok()?;
    let bbox = path.bounding_box();
    if bbox.width() <= 0.0 || bbox.height() <= 0.0 {
        return None;
    }

    let min_x = bbox.x0.floor() - 1.0;
    let min_y = bbox.y0.floor() - 1.0;
    let max_x = bbox.x1.ceil() + 1.0;
    let max_y = bbox.y1.ceil() + 1.0;
    let tile_w = ((max_x - min_x) as u32).clamp(1, 256);
    let tile_h = ((max_y - min_y) as u32).clamp(1, 256);
    let (Ok(w_u16), Ok(h_u16)) = (u16::try_from(tile_w), u16::try_from(tile_h)) else {
        return None;
    };

    path.apply_affine(Affine::translate((-min_x, -min_y)));
    let mut ctx = RenderContext::new(w_u16, h_u16);
    ctx.set_paint(AlphaColor::<Srgb>::from_rgba8(255, 255, 255, 255));
    ctx.fill_path(&path);
    ctx.flush();
    let mut target = Pixmap::new(w_u16, h_u16);
    let mut resources = Resources::new();
    ctx.render_with(
        &mut target,
        &mut resources,
        RasterizerSettings {
            target_init: TargetInit::Clear(AlphaColor::TRANSPARENT),
            ..Default::default()
        },
    );
    let mask = rgba_alpha_to_r8(&target.take_rgba8(ImageAlphaType::Alpha));
    let adv = font_ref
        .glyph_metrics(size, location)
        .advance_width(gid)
        .unwrap_or(tile_w as f32);
    atlas.insert_r8_mask(
        queue,
        key,
        tile_w,
        tile_h,
        &mask,
        min_x as f32,
        min_y as f32,
        adv,
    )
}
