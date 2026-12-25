//! RFC 6455 WebSocket cryptographic helpers, handshake codec, frame codec, and SSRF-checked broker.

mod broker;
mod client;
mod crypto;
mod frame;
mod handshake;

pub use broker::{WebSocketBroker, WsConnectionId, WsConnectionTicket};
pub use client::WsClientStream;
pub use crypto::{
    base64_decode, base64_encode, compute_accept_key, generate_client_key, generate_mask_key, sha1,
};
pub use frame::{
    WsFrame, WsOpcode, decode_server_frame, encode_client_frame, encode_client_frame_random,
};
pub use handshake::{build_upgrade_request, validate_upgrade_response};
