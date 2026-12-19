//! Human/agent control arbiter enforcing atomic `control_generation` handoffs.

use axp_browser_present::PresentationMode;
use axp_browser_proto::ControlOwner;

use crate::error::HostError;

/// Default bounded drain deadline in milliseconds for an in-flight agent op during takeover.
pub const DEFAULT_TAKEOVER_DRAIN_MS: u64 = 50;

/// Return the AXP wire protocol version served by the host runtime.
#[must_use]
pub const fn host_protocol_version() -> &'static str {
    axp_proto::PROTOCOL_VERSION
}

/// Host-side authority arbitrating live human vs agent control of a tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ControlArbiter {
    owner: ControlOwner,
    mode: PresentationMode,
    control_generation: u64,
    takeover_drain_ms: u64,
}

impl Default for ControlArbiter {
    fn default() -> Self {
        Self {
            owner: ControlOwner::Agent,
            mode: PresentationMode::Unwatched,
            control_generation: 0,
            takeover_drain_ms: DEFAULT_TAKEOVER_DRAIN_MS,
        }
    }
}

impl ControlArbiter {
    /// Current active input controller (`Agent` or `Human`).
    #[must_use]
    pub const fn owner(&self) -> ControlOwner {
        self.owner
    }

    /// Current presentation mode of the tab.
    #[must_use]
    pub const fn mode(&self) -> PresentationMode {
        self.mode
    }

    /// Monotonic control generation bumped on every handoff boundary.
    #[must_use]
    pub const fn control_generation(&self) -> u64 {
        self.control_generation
    }

    /// Configured bounded drain deadline in milliseconds.
    #[must_use]
    pub const fn takeover_drain_ms(&self) -> u64 {
        self.takeover_drain_ms
    }

    /// Attach a read-only viewer without revoking agent control.
    pub fn watch(&mut self) {
        if self.owner == ControlOwner::Agent {
            self.mode = PresentationMode::Watched;
        }
    }

    /// Detach the last viewer and return to `Unwatched` mode when agent owns control.
    pub fn detach(&mut self) {
        if self.owner == ControlOwner::Agent {
            self.mode = PresentationMode::Unwatched;
        }
    }

    /// Revoke agent dispatch atomically and grant direct human control.
    pub fn request_human_control(&mut self) -> u64 {
        self.control_generation = self.control_generation.saturating_add(1);
        self.owner = ControlOwner::Human;
        self.mode = PresentationMode::HumanControl;
        self.control_generation
    }

    /// Release human control and restore agent dispatch, bumping `control_generation`.
    pub fn release_human_control(&mut self, keep_watching: bool) -> u64 {
        self.control_generation = self.control_generation.saturating_add(1);
        self.owner = ControlOwner::Agent;
        self.mode = if keep_watching {
            PresentationMode::Watched
        } else {
            PresentationMode::Unwatched
        };
        self.control_generation
    }

    /// Check whether an agent action may dispatch under the current ownership and generation.
    pub fn check_agent_dispatch(&self, expected_control_gen: Option<u64>) -> Result<(), HostError> {
        if self.owner != ControlOwner::Agent {
            return Err(HostError::HumanControlActive {
                generation: self.control_generation,
            });
        }
        if let Some(expected) = expected_control_gen
            && expected != self.control_generation
        {
            return Err(HostError::StaleControlGeneration {
                expected: self.control_generation,
                actual: expected,
            });
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn takeover_bumps_generation_and_blocks_agent_dispatch() -> Result<(), HostError> {
        let mut arbiter = ControlArbiter::default();
        assert_eq!(host_protocol_version(), "1.0.0");
        arbiter.check_agent_dispatch(Some(0))?;

        arbiter.watch();
        assert_eq!(arbiter.mode(), PresentationMode::Watched);

        let gen1 = arbiter.request_human_control();
        assert_eq!(gen1, 1);
        assert_eq!(arbiter.owner(), ControlOwner::Human);
        assert_eq!(
            arbiter.check_agent_dispatch(Some(0)),
            Err(HostError::HumanControlActive { generation: 1 })
        );

        let gen2 = arbiter.release_human_control(false);
        assert_eq!(gen2, 2);
        assert_eq!(arbiter.mode(), PresentationMode::Unwatched);
        assert_eq!(
            arbiter.check_agent_dispatch(Some(0)),
            Err(HostError::StaleControlGeneration {
                expected: 2,
                actual: 0,
            })
        );
        arbiter.check_agent_dispatch(Some(2))?;
        Ok(())
    }
}
