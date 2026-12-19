//! Length-capped framed IPC transport, DoS caps, and `rkyv` + `bytecheck`
//! wire types shared between `axp-browser-host` and sandboxed renderers.

mod error;
mod frame;
mod limits;

pub use error::IpcError;
pub use frame::{ArchivedHandshake, FrameHeader, Handshake, HandshakeResolver, MessageTag};
pub use limits::{
    FRAME_HEADER_BYTES, IPC_MAGIC, IPC_PROTOCOL_VERSION, MAX_FDS_PER_MSG, MAX_FRAME_BYTES,
    MAX_NODES_PER_PATCH, MAX_TREE_DEPTH,
};
