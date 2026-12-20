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
mod project;
mod raster;
mod subresource;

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
    EcmarEvalReport, FarblingSeed, FrameJsRealm, ImportMap, IsolatedWorldOutcome, JsEngineKind,
    JsLimits, JsPendingFetch, JsRunOutcome, MAX_MODULES, MapModuleFetcher, ModuleFetchResponse,
    ModuleFetcher, RafMode, WatchdogTimer, eval_with_ecmar, execute_document_scripts,
    execute_document_scripts_with_modules, execute_isolated_content_scripts, same_origin_or_cors,
};
pub use layout::{
    HitLayer, HitTestOutcome, LayoutBox, LayoutTree, Rect, Viewport, compute_layout,
    measure_text_block, wrap_text_lines,
};
pub use project::{
    FindPage, FindQuery, NodeSlotRef, find_nodes, find_wire_refs, find_wire_refs_with_layout,
    project_snapshot, project_snapshot_with_layout,
};
pub use raster::{
    MAX_CAPTURE_BYTES, MAX_CAPTURE_DIM, PaintContext, RasterFrame, render_rgba_with_resources,
};
