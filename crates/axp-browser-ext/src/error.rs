//! Error types for the dual extension broker crate.

use axp_browser_proto::ProtoError;
use thiserror::Error;

/// Errors returned by extension validation, compilation, execution, and brokering.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum ExtError {
    /// Manifest JSON failed schema or version validation.
    #[error("invalid manifest: {0}")]
    InvalidManifest(String),

    /// A declarative network rule failed validation.
    #[error("invalid declarativeNetRequest rule: {0}")]
    InvalidRule(String),

    /// WebAssembly module or component failed to compile.
    #[error("wasm compilation error: {0}")]
    WasmCompile(String),

    /// WebAssembly execution trapped or failed to instantiate.
    #[error("wasm trap: {0}")]
    WasmTrap(String),

    /// WebAssembly execution exceeded its configured fuel budget.
    #[error("wasm execution exhausted fuel budget")]
    FuelExhausted,

    /// WebAssembly execution exceeded its configured epoch deadline.
    #[error("wasm execution exceeded epoch deadline")]
    EpochTimeout,

    /// WebAssembly execution exceeded its configured linear memory limit.
    #[error("wasm memory limit exceeded: {0}")]
    MemoryLimit(String),

    /// Extension attempted to invoke or claim a capability it was not granted.
    #[error("capability denied: {0}")]
    CapabilityDenied(String),

    /// Extension `storage.local` write exceeded the per-extension quota.
    #[error("extension storage quota exceeded: {0}")]
    StorageQuotaExceeded(String),

    /// An extension with the same identifier is already installed.
    #[error("extension already installed: {0}")]
    AlreadyInstalled(String),

    /// Referenced extension or export was not found.
    #[error("not found: {0}")]
    NotFound(String),

    /// JSON serialization or deserialization failed.
    #[error("serialization error: {0}")]
    Serialization(String),

    /// Filesystem read error while loading an unpacked extension package.
    #[error("extension I/O error: {0}")]
    Io(String),

    /// Unpacked extension path attempted to escape the root directory or follow a symlink.
    #[error("extension path rejected: {0}")]
    PathTraversal(String),

    /// Unpacked extension package exceeded [`crate::MAX_EXTENSION_BYTES`].
    #[error("extension package too large: {0}")]
    PackageTooLarge(String),

    /// MV3 background service worker JavaScript execution failed.
    #[error("service worker JS error: {0}")]
    JsRuntime(String),

    /// Protocol identifier or capability validation failed.
    #[error(transparent)]
    Proto(#[from] ProtoError),
}
