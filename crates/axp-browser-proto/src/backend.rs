//! Engine backend selection, local missing-capability events, and switch fencing contracts.

use serde::{Deserialize, Serialize};

/// Engine backend responsible for rendering and executing a site instance.
///
/// [`EngineBackendKind::Core`] is always the default. [`EngineBackendKind::Compat`]
/// represents an optional, separately installed compatibility sidecar that requires
/// explicit per-`(profile_id, origin)` user opt-in.
#[derive(
    Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum EngineBackendKind {
    /// Native AXP core engine backend (default).
    #[default]
    Core,
    /// Optional, removable compatibility sidecar backend.
    Compat,
}

impl EngineBackendKind {
    /// Return the stable lowercase identifier for this backend kind.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Core => "core",
            Self::Compat => "compat",
        }
    }
}

/// Local-only record of a web platform capability missing from the core engine.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MissingCapabilityEvent {
    /// Serialized origin that requested or required the missing capability.
    pub origin: String,
    /// Name of the unsupported or missing capability.
    pub capability: String,
    /// Unix timestamp in seconds when the event was recorded locally.
    pub timestamp_epoch_secs: u64,
}

/// Result of fencing an active AXP session during a `Core` to `Compat` backend switch.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompatSwitchFencingOutcome {
    /// Operation identifiers transitioned from `Dispatched` to `OutcomeUnknown`.
    pub fenced_op_ids: Vec<String>,
    /// Incremented document epoch that invalidates pre-switch `OpaqueRef` handles.
    pub new_document_epoch: u64,
    /// Always `true`: callers must reset session handles before continuing on `Compat`.
    pub reset_required: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backend_kind_default_and_as_str() {
        assert_eq!(EngineBackendKind::default(), EngineBackendKind::Core);
        assert_eq!(EngineBackendKind::Core.as_str(), "core");
        assert_eq!(EngineBackendKind::Compat.as_str(), "compat");
        assert!(EngineBackendKind::Core < EngineBackendKind::Compat);
    }

    #[test]
    fn backend_types_round_trip_json() -> Result<(), serde_json::Error> {
        let kind_raw = serde_json::to_string(&EngineBackendKind::Compat)?;
        assert_eq!(kind_raw, "\"compat\"");
        let kind_decoded: EngineBackendKind = serde_json::from_str(&kind_raw)?;
        assert_eq!(kind_decoded, EngineBackendKind::Compat);

        let event = MissingCapabilityEvent {
            origin: "https://app.example.test".to_owned(),
            capability: "webgpu".to_owned(),
            timestamp_epoch_secs: 1_700_000_000,
        };
        let event_raw = serde_json::to_string(&event)?;
        let event_decoded: MissingCapabilityEvent = serde_json::from_str(&event_raw)?;
        assert_eq!(event_decoded, event);

        let outcome = CompatSwitchFencingOutcome {
            fenced_op_ids: vec!["op-1".to_owned(), "op-2".to_owned()],
            new_document_epoch: 5,
            reset_required: true,
        };
        let outcome_raw = serde_json::to_string(&outcome)?;
        let outcome_decoded: CompatSwitchFencingOutcome = serde_json::from_str(&outcome_raw)?;
        assert_eq!(outcome_decoded, outcome);
        Ok(())
    }
}
