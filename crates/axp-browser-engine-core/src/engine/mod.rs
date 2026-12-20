//! `CoreRenderer` state machine and framed IPC `serve_loop`.

mod actions;
mod frame_state;
mod input;
mod ipc_loop;
mod renderer;

pub use frame_state::ImeTraceEvent;
pub use renderer::CoreRenderer;
