//! `CoreRenderer` state machine and framed IPC `serve_loop`.

mod actions;
mod cosmetic;
mod devtools;
mod find_in_page;
mod frame_font;
mod frame_state;
mod ime;
mod input;
mod ipc_loop;
mod navigation;
mod renderer;

pub use find_in_page::FindInPageResult;
pub use ime::ImeTraceEvent;
pub use renderer::CoreRenderer;
