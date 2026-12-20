//! Empty Landlock filesystem ruleset denying all ambient path opens.

use crate::error::SandboxError;

/// Effective enforcement state returned after applying the Landlock ruleset.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LandlockStatus {
    /// All requested Landlock V5 filesystem restrictions are enforced.
    FullyEnforced,
    /// The running kernel enforced a subset of requested Landlock restrictions.
    PartiallyEnforced,
    /// Landlock is unavailable or inactive on the running kernel.
    Unsupported,
}

/// Build and apply an empty Landlock ruleset with zero allowed filesystem paths.
pub fn apply_empty_landlock_ruleset() -> Result<LandlockStatus, SandboxError> {
    #[cfg(target_os = "linux")]
    {
        use landlock::{ABI, Access, AccessFs, Ruleset, RulesetAttr, RulesetStatus};

        let status = Ruleset::default()
            .handle_access(AccessFs::from_all(ABI::V5))
            .map_err(|err| SandboxError::Landlock(err.to_string()))?
            .create()
            .map_err(|err| SandboxError::Landlock(err.to_string()))?
            .restrict_self()
            .map_err(|err| SandboxError::Landlock(err.to_string()))?;

        match status.ruleset {
            RulesetStatus::FullyEnforced => Ok(LandlockStatus::FullyEnforced),
            RulesetStatus::PartiallyEnforced => Ok(LandlockStatus::PartiallyEnforced),
            RulesetStatus::NotEnforced => Ok(LandlockStatus::Unsupported),
        }
    }

    #[cfg(not(target_os = "linux"))]
    {
        Err(SandboxError::UnsupportedPlatform)
    }
}

/// Probe kernel Landlock ABI support without calling `restrict_self()`.
#[cfg(target_os = "linux")]
pub(crate) fn probe_landlock_status() -> LandlockStatus {
    use landlock::{ABI, Access, AccessFs, CompatLevel, Compatible, Ruleset, RulesetAttr};

    let supports = |abi: ABI| {
        Ruleset::default()
            .set_compatibility(CompatLevel::HardRequirement)
            .handle_access(AccessFs::from_all(abi))
            .and_then(Ruleset::create)
            .is_ok()
    };

    if supports(ABI::V5) {
        LandlockStatus::FullyEnforced
    } else if supports(ABI::V1) {
        LandlockStatus::PartiallyEnforced
    } else {
        LandlockStatus::Unsupported
    }
}
