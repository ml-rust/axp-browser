//! Staged semantic projection lifecycle state machine.

use crate::error::ProjectionError;

/// Four-phase lifecycle enforcing layout flush before semantic reads or delta emission.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProjectionPhase {
    /// Mutations are coalescing; semantic reads must trigger `FlushLayout` first.
    DeferDirty,
    /// Layout boxes and geometry are flushing into a consistent snapshot.
    FlushLayout,
    /// Pending detached nodes drain and semantic state finalizes.
    FinalizeProjection,
    /// Atomic `ProjectionPatch` and `GeometryScrollDelta` output emits.
    EmitDelta,
}

/// Enforced state machine tracking the active `ProjectionPhase`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProjectionLifecycle {
    phase: ProjectionPhase,
}

impl Default for ProjectionLifecycle {
    fn default() -> Self {
        Self {
            phase: ProjectionPhase::DeferDirty,
        }
    }
}

impl ProjectionLifecycle {
    /// Return the current lifecycle phase.
    #[must_use]
    pub const fn phase(&self) -> ProjectionPhase {
        self.phase
    }

    /// Advance the lifecycle to `next`, rejecting out-of-order transitions.
    pub fn transition(&mut self, next: ProjectionPhase) -> Result<(), ProjectionError> {
        let valid = matches!(
            (self.phase, next),
            (ProjectionPhase::DeferDirty, ProjectionPhase::FlushLayout)
                | (
                    ProjectionPhase::FlushLayout,
                    ProjectionPhase::FinalizeProjection
                )
                | (
                    ProjectionPhase::FinalizeProjection,
                    ProjectionPhase::EmitDelta
                )
                | (ProjectionPhase::EmitDelta, ProjectionPhase::DeferDirty)
        );
        if !valid {
            return Err(ProjectionError::InvalidTransition {
                from: self.phase,
                to: next,
            });
        }
        self.phase = next;
        Ok(())
    }

    /// Check that semantic projection state is flushed and ready for reading.
    pub fn ensure_readable(&self) -> Result<(), ProjectionError> {
        match self.phase {
            ProjectionPhase::FinalizeProjection | ProjectionPhase::EmitDelta => Ok(()),
            other => Err(ProjectionError::ReadBeforeFlush(other)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enforces_staged_lifecycle_order() -> Result<(), ProjectionError> {
        let mut lc = ProjectionLifecycle::default();
        assert_eq!(lc.phase(), ProjectionPhase::DeferDirty);
        assert!(lc.ensure_readable().is_err());
        assert!(lc.transition(ProjectionPhase::EmitDelta).is_err());

        lc.transition(ProjectionPhase::FlushLayout)?;
        lc.transition(ProjectionPhase::FinalizeProjection)?;
        lc.ensure_readable()?;
        lc.transition(ProjectionPhase::EmitDelta)?;
        lc.transition(ProjectionPhase::DeferDirty)?;
        Ok(())
    }
}
