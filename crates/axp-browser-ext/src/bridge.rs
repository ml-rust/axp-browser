//! Typed IPC command and event contracts between an extension and the browser host.

use axp_browser_proto::ExtensionId;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Typed commands sent from an extension worker to the host broker.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ExtHostCommand {
    /// Query metadata for the currently active tab.
    QueryActiveTab,
    /// Read a key from the extension's isolated `storage.local` namespace.
    ReadStorage {
        /// Storage key to read.
        key: String,
    },
    /// Write a key-value pair into the extension's isolated `storage.local` namespace.
    WriteStorage {
        /// Storage key to write.
        key: String,
        /// UTF-8 string value to store.
        value: String,
    },
    /// Remove a key from the extension's isolated `storage.local` namespace.
    RemoveStorage {
        /// Storage key to delete.
        key: String,
    },
    /// Request stylesheet injection into a specific tab.
    InjectCss {
        /// Target tab identifier.
        tab_id: u64,
        /// Raw CSS text to inject.
        css: String,
    },
    /// Register or replace a `declarativeNetRequest` ruleset for this extension.
    RegisterDnrRules {
        /// Logical ruleset identifier.
        ruleset_id: String,
        /// JSON array of MV3 DNR rule objects.
        rules_json: String,
    },
    /// Emit the result payload of an invoked extension capability.
    EmitCapabilityResult {
        /// Fully qualified capability name (`ext.<id>.<action>`).
        capability: String,
        /// Structured JSON result payload.
        payload: Value,
    },
}

/// Typed events delivered from the host broker to an extension worker.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ExtHostEvent {
    /// Active or observed tab navigated to a new URL.
    TabNavigated {
        /// Tab identifier.
        tab_id: u64,
        /// Destination URL string.
        url: String,
    },
    /// A key in the extension's `storage.local` namespace changed.
    StorageChanged {
        /// Storage key that was modified or removed.
        key: String,
    },
    /// An external caller invoked a capability owned by this extension.
    CapabilityInvoked {
        /// Fully qualified capability name (`ext.<id>.<action>`).
        capability: String,
        /// Structured JSON argument payload.
        payload: Value,
    },
    /// Extension was unloaded and its runtime resources are being torn down.
    ExtensionUnloaded {
        /// Unloaded extension identifier.
        extension_id: ExtensionId,
    },
}
