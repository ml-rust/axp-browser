//! GPU-native instanced SDF chrome/overlay renderer, single-channel `R8Unorm` glyph & monochrome
//! icon atlas, cached premultiplied `Rgba8UnormSrgb` icon atlas, and unified [`SceneDrawList`].

mod atlas_pack;
mod context;
mod damage;
mod draw_list;
mod icon_atlas;
mod pipelines;
mod scene_devtools_find;
mod scene_emit;
mod scene_overlays;
mod scene_popovers;
mod scene_text;
mod sdf_recorder;
mod shaders;
mod text_cache;

pub use atlas_pack::{AtlasAllocation, ShelfAtlasPacker};
pub use context::GpuSharedContext;
pub use damage::{
    COPY_BYTES_PER_ROW_ALIGNMENT, GpuDiagnostics, PackedDamageUpload, PresentOutcome,
    align_bytes_per_row, clamp_damage_rect, direct_damage_layout, pack_damage_subrect,
    repack_subrect_into_scratch, select_alpha_mode, select_present_mode, select_surface_format,
};
pub use draw_list::{
    ContentClipRect, DrawLayer, GLYPH_INSTANCE_STRIDE, GlyphQuadInstance, LayerBatch,
    LayerDrawList, RGBA_ICON_INSTANCE_STRIDE, RgbaIconQuadInstance, SDF_RECT_INSTANCE_STRIDE,
    SceneDrawList, SdfRectInstance, intersect_clip_rect, srgb_rgba_to_linear, stem_darkening_gamma,
};
pub use icon_atlas::{
    DEFAULT_RGBA_ICON_ATLAS_DIM, MAX_RGBA_ICON_CACHE_BYTES, MAX_RGBA_ICON_ENTRIES, RgbaIconAtlas,
    RgbaIconEntry, RgbaIconKey,
};
pub use pipelines::{
    ContentLayerPipeline, GlyphAtlasPipeline, InstanceBuffer, LayerGpuBuffers, RgbaIconPipeline,
    SdfChromePipeline, viewport_uniform_bytes,
};
pub(crate) use scene_emit::emit_gpu_scene_and_hit_map;
pub(crate) use scene_text::{emit_text_run_gpu, flush_vector_recorder_to_scene};
pub(crate) use sdf_recorder::SdfRecorder;
pub use shaders::{CONTENT_LAYER_WGSL, GLYPH_ATLAS_WGSL, RGBA_ICON_WGSL, SDF_CHROME_WGSL};
pub use text_cache::{
    ChromeGlyphAtlas, ChromeTextCache, DEFAULT_R8_ATLAS_DIM, GlyphAtlasEntry, GlyphAtlasKey,
    MAX_CHROME_TEXT_CACHE_BYTES, MAX_CHROME_TEXT_CACHE_ENTRIES, MAX_SHAPED_RUN_GLYPHS,
    ShapedRunCacheEntry, ShapedRunKey,
};
