//! Brokered network and transfer security primitives for `axp-browser`.
//!
//! Enforces transfer byte caps, `Content-Disposition` filename sanitization,
//! and content-addressed SHA-256 verification without parsing untrusted page payloads.

mod broker;
mod error;
mod loopback;
mod transfer;

pub use broker::{
    TransferBroker, TransferReceipt, sanitize_redirect_headers, validate_transfer_id,
};
pub use error::NetError;
pub use loopback::{HttpResponse, LoopbackHttpClient, MAX_HTTP_BODY_BYTES};
pub use transfer::{
    DEFAULT_MAX_DOWNLOAD_BYTES, DEFAULT_MAX_UPLOAD_BYTES, MAX_FILENAME_BYTES, TransferLimits,
    sanitize_filename, sha256_hex,
};
