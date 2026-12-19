//! Brokered network and transfer security primitives for `axp-browser`.
//!
//! Enforces transfer byte caps, `Content-Disposition` filename sanitization,
//! and content-addressed SHA-256 verification without parsing untrusted page payloads.

mod error;
mod transfer;

pub use error::NetError;
pub use transfer::{
    DEFAULT_MAX_DOWNLOAD_BYTES, DEFAULT_MAX_UPLOAD_BYTES, MAX_FILENAME_BYTES, TransferLimits,
    sanitize_filename, sha256_hex,
};
