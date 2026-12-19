//! Consolidated integration smoke tests for `axp-browser-projection`.

use axp_browser_projection::{
    CoalescingDirtyMap, DirtyMask, ProjectionError, ProjectionLifecycle, ProjectionPhase, SlotIndex,
};

#[test]
fn lifecycle_and_dirty_coalescing_smoke() -> Result<(), ProjectionError> {
    let mut lifecycle = ProjectionLifecycle::default();
    let mut dirty = CoalescingDirtyMap::default();

    dirty.mark(SlotIndex(5), DirtyMask::ATTRIBUTES);
    dirty.mark(SlotIndex(5), DirtyMask::GEOMETRY);
    assert_eq!(dirty.len(), 1);

    lifecycle.transition(ProjectionPhase::FlushLayout)?;
    lifecycle.transition(ProjectionPhase::FinalizeProjection)?;
    lifecycle.ensure_readable()?;
    lifecycle.transition(ProjectionPhase::EmitDelta)?;

    let drained = dirty.drain_sorted();
    assert_eq!(drained.len(), 1);
    assert!(drained[0].1.contains(DirtyMask::ATTRIBUTES));
    assert!(drained[0].1.contains(DirtyMask::GEOMETRY));
    Ok(())
}
