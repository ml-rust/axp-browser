//! Standard Web APIs (`URL`, `URLSearchParams`, `Headers`, `FormData`,
//! `AbortController`/`AbortSignal`, `queueMicrotask`, `requestAnimationFrame`,
//! and lazy `<canvas>.getContext('2d')`) for `ecmar`.

mod abort_sched;
mod base64;
mod cache_api;
mod canvas;
mod canvas_export;
mod canvas_image;
mod canvas_image_data;
mod channel;
mod channel_delivery;
mod collections;
mod eme;
mod helpers;
mod path2d;
mod structured_clone;
mod structured_clone_de;
mod structured_clone_direct;
mod structured_clone_ser;
mod structured_clone_wire;
mod url;
mod webgl2;
mod webgl2_ext;
mod webgl2_v2;

pub(crate) use abort_sched::{
    cancel_doc_raf_and_microtasks, drain_animation_frames, drain_animation_frames_with_mode,
    drain_microtasks, drain_one_raf_wave, pending_raf_count, read_abort_signal_id,
};
pub(crate) use cache_api::install_cache_api;
pub(crate) use canvas::{element_get_context, evict_doc_canvas_contexts, snapshot_canvas_frames};
pub(crate) use canvas_export::{element_to_blob, element_to_data_url};
pub(crate) use channel::{deliver_remote_port_message, materialize_remote_ports};
pub(crate) use collections::extract_headers_entries;
pub(crate) use eme::is_media_keys_object;
pub(crate) use helpers::{
    alloc_typed_array, collect_pairs_from_object, install_web_std_apis, is_callable,
};
pub(crate) use structured_clone::SerializedValue;
pub(crate) use structured_clone_de::deserialize_value;
pub(crate) use structured_clone_direct::structured_clone_with_ports;
pub(crate) use structured_clone_ser::{serialize_for_transfer, serialize_for_transfer_with_ports};
pub(crate) use webgl2::webgl_context_dimensions;
