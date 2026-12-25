//! WHATWG Streams API (`ReadableStream`, `WritableStream`, `TransformStream`,
//! `CompressionStream`, `DecompressionStream`) for `ecmar`.

mod helpers;
mod readable;
mod transform;
mod writable;

pub(crate) use helpers::install_streams_apis;
pub(crate) use readable::{
    ReadableInner, build_readable_stream_obj, close_readable_inner, enqueue_into_inner,
    is_readable_stream_used, make_byte_readable_stream,
};
