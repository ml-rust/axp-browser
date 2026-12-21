//! WHATWG Streams API (`ReadableStream`, `WritableStream`, `TransformStream`,
//! `CompressionStream`, `DecompressionStream`) for `ecmar`.

mod helpers;
mod readable;
mod transform;
mod writable;

pub(crate) use helpers::install_streams_apis;
pub(crate) use readable::make_byte_readable_stream;
