//! Lightweight HTML5/DOM core renderer backend (`R1` Candidate B) for `axp-browser`.

mod canvas2d;
mod css;
mod dom;
mod engine;
mod error;
mod fonts;
mod images;
mod js;
mod layout;
mod pdf_viewer;
mod project;
mod raster;
mod subresource;
mod text_shaping;
mod webgl2;
mod webgl2_raster;

pub use canvas2d::{
    Canvas2D, CanvasImageData, MAX_CANVAS_BYTES, MAX_CANVAS_DIM, MAX_TOTAL_CANVAS_BYTES,
};
pub use css::{
    AlignItems, BoxEdges, Color, ColorScheme, ComputedStyle, Display, FlexDirection, FlexWrap,
    GridLine, GridPlacement, GridTrack, GridTracks, JustifyContent, Length, MAX_GRID_TRACKS,
    MediaEnv, Position, StyleMap, Visibility, compute_styles, compute_styles_with_cosmetic,
    compute_styles_with_media,
};
pub use dom::{
    HTML_CHUNK_BYTES, NO_NODE, NodeKind, NodeSlot, ShadowMode, ShadowRootMeta, SlabDom,
    parse_html_chunked, utf8_to_utf16_offset, utf16_to_utf8_offset,
};
pub use engine::{
    ConsoleEvalResult, CoreRenderer, FindInPageResult, ImeTraceEvent, MAX_REPL_EXPR_BYTES,
    MAX_REPL_RESULT_BYTES,
};
pub use error::CoreEngineError;
#[cfg(target_os = "linux")]
pub use fonts::build_bundled_orlo_font_slab;
pub use fonts::{BUNDLED_ORLO_FONTS, BundledFontFace, resolve_bundled_orlo_font};
pub use images::{
    DEFAULT_IMAGE_CACHE_BYTES, DecodedImage, DecodedImageCache, ImageDimensions, MAX_IMAGE_DIM,
    decode_image_rgba, probe_image_dimensions,
};
pub use js::{
    EcmarDomOutcome, EcmarEvalReport, FarblingSeed, FrameJsRealm, ImportMap, IsolatedWorldOutcome,
    JsEngineKind, JsLimits, JsPendingFetch, JsRunOutcome, MAX_DOM_MUTATIONS, MAX_MODULES,
    MAX_TEXT_BYTES, MapModuleFetcher, ModuleFetchResponse, ModuleFetcher, RafMode, WatchdogTimer,
    eval_with_ecmar, execute_document_scripts, execute_document_scripts_with_modules,
    execute_dom_script_with_ecmar, execute_isolated_content_scripts, same_origin_or_cors,
};
pub use layout::{
    HitLayer, HitTestOutcome, LayoutBox, LayoutTree, Rect, Viewport, compute_layout,
    measure_text_block, wrap_text_lines,
};
pub use pdf_viewer::{
    MAX_PDF_BYTES, MAX_PDF_PAGES, PdfDocumentSummary, PdfPageSummary, is_pdf_bytes,
    parse_pdf_document, render_pdf_viewer_html,
};
pub use project::{
    FindPage, FindQuery, NodeSlotRef, find_nodes, find_wire_refs, find_wire_refs_with_layout,
    project_snapshot, project_snapshot_with_layout,
};
pub use raster::{
    MAX_CAPTURE_BYTES, MAX_CAPTURE_DIM, PaintContext, RasterFrame, render_rgba_with_resources,
};
pub use text_shaping::{
    ScriptKind, ShapedRun, TextDirection, detect_base_direction, needs_shaping, shape_paragraph,
};
pub use webgl2::{
    ARRAY_BUFFER, COLOR_BUFFER_BIT, COMPILE_STATUS, DEPTH_BUFFER_BIT, DYNAMIC_DRAW,
    ELEMENT_ARRAY_BUFFER, FLOAT, FRAGMENT_SHADER, LINK_STATUS, MAX_BUFFERS, MAX_PROGRAMS,
    MAX_SHADERS, MAX_VERTICES, MAX_WEBGL_BYTES, MAX_WEBGL_DIM, RGBA, STATIC_DRAW, TRIANGLES,
    UNSIGNED_BYTE, VERTEX_SHADER, WebGl2Command, WebGl2Context,
};
