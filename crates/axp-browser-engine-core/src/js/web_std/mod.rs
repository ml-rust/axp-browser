//! Standard Web APIs (`URL`, `URLSearchParams`, `Headers`, `FormData`,
//! `AbortController`/`AbortSignal`, `queueMicrotask`, `requestAnimationFrame`,
//! and lazy `<canvas>.getContext('2d')`) for `boa_engine`.

mod abort_sched;
mod canvas;
mod collections;
mod helpers;
mod url;

pub(crate) use abort_sched::{
    drain_animation_frames, drain_animation_frames_with_mode, drain_microtasks, enqueue_microtask,
};
pub(crate) use canvas::{element_get_context, snapshot_canvas_frames};
pub(crate) use helpers::install_web_std_apis;
