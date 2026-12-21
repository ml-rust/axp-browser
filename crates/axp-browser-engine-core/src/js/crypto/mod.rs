//! Pure-Rust Web Crypto API (`crypto.getRandomValues`, `crypto.randomUUID`, `crypto.subtle`) for `ecmar`.

mod aead_kdf;
mod ecdsa;
mod helpers;
mod jwk;
mod subtle;

pub(crate) use subtle::install_crypto_api;
