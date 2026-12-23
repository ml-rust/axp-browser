//! Authoritative browser profile management commands backed by [`crate::profile_registry::ProfileRegistry`].

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::adapter::EngineAdapter;
use crate::commands::envelope::{ActorContext, BrowserCommandService, ExecOptions};
use crate::error::HostError;
use crate::profile_registry::validate_profile_id_or_ephemeral;

/// Typed summary of a browser profile container and its live tab count.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileSummary {
    /// Validated profile identifier (persistent or `ephemeral:<id>`).
    pub profile_id: String,
    /// Whether this profile is the host's default profile.
    pub is_default: bool,
    /// Number of currently open tabs bound to this profile.
    pub active_tab_count: usize,
}

impl<A: EngineAdapter + 'static> BrowserCommandService<'_, A> {
    /// List known profiles with live open tab counts from [`crate::server::state::BrowserServerState`].
    #[must_use]
    pub async fn list_profiles(&self) -> Vec<ProfileSummary> {
        let default_id = self.state.default_profile_id();
        let mut counts: BTreeMap<String, usize> = BTreeMap::new();
        counts.insert(default_id.to_owned(), 0);

        if let Some(registry) = self.state.profile_registry_ref() {
            for id in registry.list_ids() {
                counts.entry(id).or_insert(0);
            }
        }

        {
            let tabs = self.state.tabs.lock().await;
            for tab in tabs.values() {
                *counts.entry(tab.profile_id.clone()).or_insert(0) += 1;
            }
        }

        counts
            .into_iter()
            .map(|(profile_id, active_tab_count)| ProfileSummary {
                is_default: profile_id == default_id,
                profile_id,
                active_tab_count,
            })
            .collect()
    }

    /// Create or open an isolated profile container in [`crate::profile_registry::ProfileRegistry`].
    ///
    /// Returns [`HostError::ControlDisabled`] if this host instance has no configured
    /// [`crate::profile_registry::ProfileRegistry`].
    pub fn create_profile(
        &self,
        _actor: &ActorContext,
        profile_id: &str,
        opts: &ExecOptions,
    ) -> Result<ProfileSummary, HostError> {
        self.check_expected_revision(opts)?;
        let _kind = validate_profile_id_or_ephemeral(profile_id)?;
        let registry =
            self.state
                .profile_registry_ref()
                .ok_or_else(|| HostError::ControlDisabled {
                    control: "profile.create".to_owned(),
                    reason: "profile registry is not configured on this host".to_owned(),
                })?;

        let summary = ProfileSummary {
            profile_id: profile_id.to_owned(),
            is_default: profile_id == self.state.default_profile_id(),
            active_tab_count: 0,
        };
        if opts.dry_run {
            return Ok(summary);
        }

        let _ctx = registry.get_or_open(profile_id)?;
        let rev = self.state.next_rev();
        self.state
            .notify_state_changed("state://browser/profiles", rev);
        Ok(summary)
    }
}
