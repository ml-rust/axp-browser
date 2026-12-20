//! `SocketPairAdapter` multiplexing `EngineAdapter` calls over framed Unix IPC.

mod adapter;
mod input;
mod net_bridge;
mod observe;
mod url_util;
mod wire_codec;

pub use adapter::{SocketPairAdapter, serve_renderer_loop};
