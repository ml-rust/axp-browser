//! Extension identifier, kind, and namespaced capability contracts.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::ProtoError;

const MAX_EXT_ID_LEN: usize = 64;
const MAX_ACTION_LEN: usize = 64;

/// Validated extension identifier matching `[a-z0-9_-]{1,64}`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String")]
pub struct ExtensionId(String);

impl ExtensionId {
    /// Validate and construct an [`ExtensionId`].
    pub fn new(raw: &str) -> Result<Self, ProtoError> {
        if raw.is_empty() || raw.len() > MAX_EXT_ID_LEN {
            return Err(ProtoError::InvalidExtensionId(raw.to_owned()));
        }
        if !raw
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
        {
            return Err(ProtoError::InvalidExtensionId(raw.to_owned()));
        }
        Ok(Self(raw.to_owned()))
    }

    /// Return the underlying validated identifier string.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ExtensionId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl TryFrom<String> for ExtensionId {
    type Error = ProtoError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::new(&value)
    }
}

/// Supported extension packaging formats.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ExtensionKind {
    /// Sandboxed WebAssembly component or module executed by the broker runtime.
    WasmComponent,
    /// Declarative Manifest V3 package (manifest metadata and DNR network rules).
    Mv3Package,
}

/// Public display entry describing an installed extension for manager surfaces.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExtensionEntry {
    /// Extension identifier.
    pub id: String,
    /// Human-readable extension name.
    pub name: String,
    /// Extension version string.
    pub version: String,
    /// Whether the extension is currently enabled.
    pub enabled: bool,
    /// Granted permission strings displayed in the manager UI.
    pub permissions: Vec<String>,
}

#[derive(Deserialize)]
struct RawExtensionCapability {
    extension_id: ExtensionId,
    action: String,
}

/// Namespaced capability identifier exposed by an extension (`ext.<id>.<action>`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "RawExtensionCapability")]
pub struct ExtensionCapability {
    /// Owning extension identifier.
    pub extension_id: ExtensionId,
    /// Validated capability action suffix matching `[a-z0-9_.-]{1,64}`.
    pub action: String,
}

impl TryFrom<RawExtensionCapability> for ExtensionCapability {
    type Error = ProtoError;

    fn try_from(raw: RawExtensionCapability) -> Result<Self, Self::Error> {
        Self::new(raw.extension_id, &raw.action)
    }
}

impl ExtensionCapability {
    /// Validate `action` and construct an [`ExtensionCapability`].
    pub fn new(extension_id: ExtensionId, action: &str) -> Result<Self, ProtoError> {
        validate_capability_action(action)?;
        Ok(Self {
            extension_id,
            action: action.to_owned(),
        })
    }

    /// Return the fully qualified capability name `ext.<id>.<action>`.
    #[must_use]
    pub fn full_name(&self) -> String {
        format!("ext.{}.{}", self.extension_id.as_str(), self.action)
    }
}

/// Validate `action` and format the namespaced capability string `ext.<id>.<action>`.
pub fn ext_capability_name(ext_id: &ExtensionId, action: &str) -> Result<String, ProtoError> {
    validate_capability_action(action)?;
    Ok(format!("ext.{}.{}", ext_id.as_str(), action))
}

fn validate_capability_action(action: &str) -> Result<(), ProtoError> {
    if action.is_empty()
        || action.len() > MAX_ACTION_LEN
        || action.starts_with('.')
        || action.ends_with('.')
        || action.contains("..")
    {
        return Err(ProtoError::InvalidCapabilityAction(action.to_owned()));
    }
    if !action.bytes().all(|b| {
        b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-' || b == b'.'
    }) {
        return Err(ProtoError::InvalidCapabilityAction(action.to_owned()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extension_id_validates_charset_and_length() {
        assert!(ExtensionId::new("ad-guard_1").is_ok());
        assert!(ExtensionId::new("").is_err());
        assert!(ExtensionId::new("BadCase").is_err());
        assert!(ExtensionId::new("has.dot").is_err());
        assert!(ExtensionId::new(&"a".repeat(64)).is_ok());
        assert!(ExtensionId::new(&"a".repeat(65)).is_err());
    }

    #[test]
    fn extension_id_serde_enforces_validation() {
        let valid: Result<ExtensionId, _> = serde_json::from_str("\"ublock_lite\"");
        assert_eq!(
            valid.as_ref().map(ExtensionId::as_str).ok(),
            Some("ublock_lite")
        );

        let invalid: Result<ExtensionId, _> = serde_json::from_str("\"INVALID!\"");
        assert!(invalid.is_err());
    }

    #[test]
    fn extension_capability_formats_and_rejects_bad_actions() -> Result<(), ProtoError> {
        let id = ExtensionId::new("reader-mode")?;
        let cap = ExtensionCapability::new(id.clone(), "toggle.view")?;
        assert_eq!(cap.full_name(), "ext.reader-mode.toggle.view");
        assert_eq!(
            ext_capability_name(&id, "toggle.view")?,
            "ext.reader-mode.toggle.view"
        );

        assert!(ext_capability_name(&id, "").is_err());
        assert!(ext_capability_name(&id, ".leading").is_err());
        assert!(ext_capability_name(&id, "trailing.").is_err());
        assert!(ext_capability_name(&id, "double..dot").is_err());
        assert!(ext_capability_name(&id, "Upper").is_err());
        assert!(ext_capability_name(&id, &"x".repeat(65)).is_err());
        Ok(())
    }

    #[test]
    fn extension_capability_serde_enforces_validation() {
        let valid: Result<ExtensionCapability, _> =
            serde_json::from_str(r#"{"extension_id":"reader-mode","action":"toggle.view"}"#);
        assert!(valid.is_ok());

        let invalid: Result<ExtensionCapability, _> =
            serde_json::from_str(r#"{"extension_id":"reader-mode","action":"Invalid..Action"}"#);
        assert!(invalid.is_err());
    }
}
