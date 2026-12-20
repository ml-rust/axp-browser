//! `SocketPairAdapter` multiplexing `EngineAdapter` calls over framed Unix IPC.

mod adapter;
mod net_bridge;
mod wire_codec;

pub use adapter::{SocketPairAdapter, serve_renderer_loop};
