//! Disjoint permission types for the human site plane and the AXP agent plane.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

/// Site permission categories governed exclusively by the human browser plane.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PermissionKind {
    /// Video capture device access.
    Camera,
    /// Audio capture device access.
    Microphone,
    /// Desktop notification display.
    Notifications,
    /// JavaScript execution permission.
    JavaScript,
    /// Clipboard read access.
    ClipboardRead,
    /// Clipboard write access.
    ClipboardWrite,
    /// Geolocation API access.
    Geolocation,
    /// Media autoplay permission.
    Autoplay,
    /// WebAuthn / passkey ceremony permission.
    WebAuthn,
    /// Private/local network access from a public origin.
    LocalNetwork,
}

impl PermissionKind {
    /// Return the stable lowercase storage key for this permission kind.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Camera => "camera",
            Self::Microphone => "microphone",
            Self::Notifications => "notifications",
            Self::JavaScript => "javascript",
            Self::ClipboardRead => "clipboard_read",
            Self::ClipboardWrite => "clipboard_write",
            Self::Geolocation => "geolocation",
            Self::Autoplay => "autoplay",
            Self::WebAuthn => "webauthn",
            Self::LocalNetwork => "local_network",
        }
    }
}

/// Persisted human decision for a site permission request.
#[derive(
    Copy, Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum PermissionDecision {
    /// Explicitly allowed by the human user.
    Allow,
    /// Explicitly denied by the human user.
    Deny,
    /// No standing decision recorded; prompt the human user.
    #[default]
    Prompt,
}

impl PermissionDecision {
    /// Encode the decision as a stable single-byte storage tag.
    #[must_use]
    pub const fn to_u8(self) -> u8 {
        match self {
            Self::Prompt => 0,
            Self::Allow => 1,
            Self::Deny => 2,
        }
    }

    /// Decode a decision from its single-byte storage tag.
    ///
    /// Unknown values fail closed to [`Self::Prompt`].
    #[must_use]
    pub const fn from_u8(value: u8) -> Self {
        match value {
            1 => Self::Allow,
            2 => Self::Deny,
            _ => Self::Prompt,
        }
    }
}

/// Independent AXP agent modality grant categories.
///
/// Each modality is granted independently: holding [`Self::Semantic`] never implies
/// access to [`Self::Image`], [`Self::Video`], [`Self::Audio`], or [`Self::Events`].
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModalityKind {
    /// Semantic DOM/AXP tree observation and query access.
    Semantic,
    /// Still screenshot or raster image capture access.
    Image,
    /// Video frame stream capture access.
    Video,
    /// Audio stream capture access.
    Audio,
    /// Real-time event stream subscription access.
    Events,
}

/// Scoped authority grant issued to an AXP agent session.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentGrantScope {
    /// Browser profile identifiers this session may access.
    pub allowed_profiles: BTreeSet<String>,
    /// Workspace identifiers this session may access.
    pub allowed_workspaces: BTreeSet<String>,
    /// Origin patterns permitted for agent navigation and actions.
    pub origin_patterns: Vec<String>,
    /// Capability identifiers granted to this session.
    pub capabilities: BTreeSet<String>,
    /// Modalities independently granted to this session.
    pub modalities: BTreeSet<ModalityKind>,
    /// Optional maximum number of dispatched actions before budget exhaustion.
    pub max_actions: Option<u64>,
    /// Optional filesystem root permitted for brokered transfers.
    pub transfer_root: Option<String>,
}

impl AgentGrantScope {
    /// Return `true` only when `modality` is explicitly present in [`Self::modalities`].
    #[must_use]
    pub fn permits_modality(&self, modality: ModalityKind) -> bool {
        self.modalities.contains(&modality)
    }

    /// Return `true` only when `profile_id` is explicitly present in [`Self::allowed_profiles`].
    #[must_use]
    pub fn permits_profile(&self, profile_id: &str) -> bool {
        self.allowed_profiles.contains(profile_id)
    }

    /// Return `true` only when `capability` is explicitly present in [`Self::capabilities`].
    #[must_use]
    pub fn permits_capability(&self, capability: &str) -> bool {
        self.capabilities.contains(capability)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn permission_decision_round_trips_and_defaults_to_prompt() {
        assert_eq!(PermissionDecision::default(), PermissionDecision::Prompt);
        for d in [
            PermissionDecision::Prompt,
            PermissionDecision::Allow,
            PermissionDecision::Deny,
        ] {
            assert_eq!(PermissionDecision::from_u8(d.to_u8()), d);
        }
        assert_eq!(PermissionDecision::from_u8(255), PermissionDecision::Prompt);
    }

    #[test]
    fn agent_grant_scope_checks_fields_independently() {
        let mut scope = AgentGrantScope::default();
        scope.allowed_profiles.insert("work".to_owned());
        scope.capabilities.insert("browser.observe".to_owned());
        scope.modalities.insert(ModalityKind::Semantic);

        assert!(scope.permits_profile("work"));
        assert!(!scope.permits_profile("personal"));
        assert!(scope.permits_capability("browser.observe"));
        assert!(!scope.permits_capability("browser.act"));
        assert!(scope.permits_modality(ModalityKind::Semantic));
        assert!(!scope.permits_modality(ModalityKind::Image));
        assert!(!scope.permits_modality(ModalityKind::Video));
        assert!(!scope.permits_modality(ModalityKind::Audio));
        assert!(!scope.permits_modality(ModalityKind::Events));
    }
}
