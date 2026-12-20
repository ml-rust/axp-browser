//! Standard Web APIs (`URL`, `URLSearchParams`, `Headers`, `FormData`,
//! `AbortController`/`AbortSignal`, `queueMicrotask`, `requestAnimationFrame`,
//! and lazy `<canvas>.getContext('2d')`) for `boa_engine`.

mod abort_sched;
mod canvas;
mod channel;
mod collections;
mod eme;
mod helpers;
mod url;
mod webgl2;

pub(crate) use abort_sched::{
    drain_animation_frames, drain_animation_frames_with_mode, drain_microtasks, drain_one_raf_wave,
    enqueue_microtask, pending_raf_count,
};
pub(crate) use canvas::{element_get_context, snapshot_canvas_frames};
pub(crate) use eme::is_media_keys_object;
pub(crate) use helpers::install_web_std_apis;
