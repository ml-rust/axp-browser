//! Lightweight HTML5/DOM core renderer backend (`R1` Candidate B) for `axp-browser`.

mod canvas2d;
mod css;
mod dom;
mod dom_mutate;
mod dom_offsets;
mod dom_ops;
mod dom_simple_fragment;
mod engine;
mod error;
mod font_decode;
mod font_decode_woff2;
mod font_face;
mod font_fallback;
mod fonts;
mod images;
mod inner_text;
mod js;
mod layout;
mod line_break;
mod multipart;
mod opentype_cache;
mod opentype_gpos;
mod opentype_gsub;
mod opentype_shaper;
mod pdf_viewer;
mod project;
mod project_budget;
mod raster;
mod shaping_metrics;
mod storage_engine;
mod subresource;
mod svg;
mod text_bidi;
mod text_bidi_classify;
mod text_shaping;
mod url_pattern;
mod webgl2;
mod webgl2_commands;
mod webgl2_raster;

pub use canvas2d::{
    Canvas2D, CanvasCompositeOp, CanvasGradient, CanvasImageData, CanvasPaintStyle, CanvasPattern,
    CanvasPatternRepeat, CanvasTextMetrics, ClipRect, GradientStop, IDENTITY_TRANSFORM,
    MAX_CANVAS_BYTES, MAX_CANVAS_DIM, MAX_TOTAL_CANVAS_BYTES,
};
pub use css::{
    AlignItems, BoxEdges, Color, ColorScheme, CompiledStylesheet, ComputedStyle, ContainerQuery,
    ContainerSize, Cursor, Display, FlexDirection, FlexWrap, Float, GridLine, GridPlacement,
    GridTrack, GridTrackBound, GridTracks, ImageSetCandidate, ImportRule, JustifyContent, Length,
    MAX_GRID_TRACKS, MediaEnv, Position, PropertyRegistry, PropertySyntax, RegisteredProperty,
    SafeAreaInsets, ScopeRule, StyleMap, TextTransform, Visibility, WhiteSpace,
    compute_single_element_style, compute_styles, compute_styles_with_cosmetic,
    compute_styles_with_media, eval_container_query, eval_supports_query, parse_container_prelude,
    parse_image_set, parse_import_rule, parse_scope_prelude, resolve_env_references,
    resolve_image_set, validate_syntax_value,
};
pub use dom::{
    HTML_CHUNK_BYTES, NO_NODE, NodeKind, NodeSlot, ShadowMode, ShadowRootMeta, SlabDom,
    parse_html_chunked, utf8_to_utf16_offset, utf16_to_utf8_offset,
};
pub use engine::{
    ConsoleEvalResult, CoreRenderer, EngineFrameTree, FindInPageResult, FrameTreeNode,
    FrameTreeSnapshot, ImeTraceEvent, MAX_REPL_EXPR_BYTES, MAX_REPL_RESULT_BYTES,
};
pub use error::CoreEngineError;
pub use font_decode::{FontDecodeError, decode_web_font};
pub use font_face::{
    FontFaceLoadState, FontFaceRegistry, FontFaceRule, FontFaceSrc, UnicodeRange,
    parse_font_face_rule, parse_unicode_range,
};
pub use font_fallback::{GenericFontFamily, SystemFontEntry, SystemFontFallback};
#[cfg(target_os = "linux")]
pub use fonts::build_bundled_orlo_font_slab;
pub use fonts::{BUNDLED_ORLO_FONTS, BundledFontFace, resolve_bundled_orlo_font};
pub use images::{
    DEFAULT_IMAGE_CACHE_BYTES, DecodedImage, DecodedImageCache, ImageDimensions, MAX_IMAGE_DIM,
    decode_image_rgba, probe_image_dimensions,
};
#[cfg(feature = "bench-cpu-clock")]
pub use js::set_performance_cpu_clock_enabled;
#[cfg(feature = "site-replay")]
pub use js::set_replay_env;
pub use js::{
    AutoplayDecision, AutoplayState, EcmarDomOutcome, EcmarEvalReport, FarblingSeed, FrameJsRealm,
    ImportMap, IsolatedWorldOutcome, JsEngineKind, JsLimits, JsPendingFetch, JsRunOutcome,
    MAX_BLOCKED_NOTICES, MAX_DOM_MUTATIONS, MAX_GEOLOCATION_WATCHES, MAX_MODULES, MAX_TEXT_BYTES,
    MapModuleFetcher, ModuleFetchResponse, ModuleFetcher, RafMode, USER_ACTIVATION_WINDOW_MS,
    WatchdogTimer, eval_with_ecmar, evaluate_autoplay, execute_document_scripts,
    execute_document_scripts_with_modules, execute_dom_script_with_ecmar,
    execute_isolated_content_scripts, has_transient_user_activation, same_origin_or_cors,
};
pub use layout::{
    BoxPaintEffects, ClientMetrics, HitLayer, HitTestOutcome, InlineRun, LayoutBox,
    LayoutFontResolver, LayoutTree, OffsetMetrics, Rect, ScrollMetrics, Viewport, compute_layout,
    compute_layout_with_fonts, compute_layout_with_images, compute_layout_with_resources,
    measure_text_block, render_wrapped_line, wrap_text_lines, wrap_text_lines_with_mode,
};
pub use line_break::{BreakOpportunity, WhiteSpaceMode, find_line_breaks, wrap_with_uax14};
pub use multipart::{
    MultipartPart, MultipartPayload, encode_multipart, escape_header_param, generate_boundary,
};
pub use opentype_shaper::{PositionedGlyph, shape_run_opentype};
pub use pdf_viewer::{
    MAX_PDF_BYTES, MAX_PDF_PAGES, PdfDocumentSummary, PdfPageSummary, is_pdf_bytes,
    parse_pdf_document, render_pdf_viewer_html,
};
pub use project::{
    FindPage, FindQuery, NodeSlotRef, find_nodes, find_wire_refs, find_wire_refs_with_layout,
    project_snapshot, project_snapshot_with_layout, project_snapshot_with_layout_and_focus,
};
pub use project_budget::apply_head_tail_budget;
pub use raster::{
    MAX_CAPTURE_BYTES, MAX_CAPTURE_DIM, PaintContext, RasterFrame, render_rgba_with_resources,
    render_rgba_with_resources_scaled,
};
pub use shaping_metrics::{
    ShapedCluster, VariableAxisConfig, measure_shaped_width, shape_clusters,
};
pub use storage_engine::{
    DEFAULT_IDB_QUOTA_BYTES, DEFAULT_OPFS_QUOTA_BYTES, IdbCursorDirection, IdbCursorEntry,
    IdbIndexSpec, IdbKey, IdbKeyRange, IdbRecord, IndexedDbEngine, OpfsDirectory, OpfsRoot,
    OpfsSyncAccessHandle, StorageError,
};
pub use svg::{
    build_svg_display_list, compute_svg_bbox, compute_viewbox_transform, parse_svg_path,
    parse_svg_transform, parse_viewbox, rasterize_svg_display_list_cpu,
};
pub use text_shaping::{
    ScriptKind, ShapedRun, TextDirection, detect_base_direction, group_devanagari_clusters,
    mirror_paired_bracket, needs_shaping, shape_paragraph,
};
pub use url_pattern::{
    UrlPattern, UrlPatternComponentResult, UrlPatternError, UrlPatternInit, UrlPatternResult,
};
pub use webgl2::{
    ALWAYS, ARRAY_BUFFER, BLEND, COLOR_ATTACHMENT0, COLOR_BUFFER_BIT, COMPILE_STATUS,
    DEPTH_BUFFER_BIT, DEPTH_TEST, DYNAMIC_DRAW, ELEMENT_ARRAY_BUFFER, EQUAL, FLOAT,
    FRAGMENT_SHADER, FRAMEBUFFER, LEQUAL, LESS, LINK_STATUS, MAX_BUFFERS, MAX_FRAMEBUFFERS,
    MAX_PROGRAMS, MAX_SHADERS, MAX_TEXTURES, MAX_VERTEX_ARRAYS, MAX_VERTICES, MAX_WEBGL_BYTES,
    MAX_WEBGL_DIM, ONE_MINUS_SRC_ALPHA, RGBA, SCISSOR_TEST, SRC_ALPHA, STATIC_DRAW,
    STENCIL_BUFFER_BIT, STENCIL_TEST, TEXTURE_2D, TRIANGLES, UNSIGNED_BYTE, UNSIGNED_INT,
    UNSIGNED_SHORT, VERTEX_SHADER, WebGl2Command, WebGl2Context,
};
