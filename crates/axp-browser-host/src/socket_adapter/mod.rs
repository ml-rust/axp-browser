//! `SocketPairAdapter` multiplexing `EngineAdapter` calls over framed Unix IPC.

mod adapter;
mod net_bridge;

pub use adapter::{SocketPairAdapter, serve_renderer_loop};
