//! `CoreRenderer` state machine and framed IPC `serve_loop`.

mod actions;
mod devtools;
mod frame_state;
mod ime;
mod input;
mod ipc_loop;
mod renderer;

pub use ime::ImeTraceEvent;
pub use renderer::CoreRenderer;
