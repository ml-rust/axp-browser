//! Lightweight HTML5/DOM core renderer backend (`R1` Candidate B) for `axp-browser`.

mod dom;
mod engine;
mod error;
mod http;
mod project;

pub use dom::{
    HTML_CHUNK_BYTES, NO_NODE, NodeKind, NodeSlot, SlabDom, parse_html_chunked,
    utf8_to_utf16_offset, utf16_to_utf8_offset,
};
pub use engine::{CoreRenderer, ImeTraceEvent};
pub use error::CoreEngineError;
pub use http::{HttpResponse, LoopbackHttpClient, MAX_HTTP_BODY_BYTES};
pub use project::{FindPage, FindQuery, NodeSlotRef, find_nodes, find_wire_refs, project_snapshot};
