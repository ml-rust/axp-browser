//! Consolidated integration smoke tests for `axp-browser-projection`.

use axp_browser_projection::{
    CoalescingDirtyMap, DeltaOp, DirtyMask, NO_PARENT_SLOT, ProjectedNode, ProjectedTree,
    ProjectionError, ProjectionLifecycle, ProjectionPhase, RelationKind, ReverseRelationCache,
    SlotIndex, StructuralJournal, apply_delta, compute_reparenting_lca,
};

fn make_node(
    slot: u32,
    parent: u32,
    role: &str,
    name: &str,
    value: Option<&str>,
    live_region: bool,
) -> ProjectedNode {
    ProjectedNode {
        slot,
        generation: 1,
        parent,
        role: role.to_owned(),
        name: name.to_owned(),
        value: value.map(str::to_owned),
        live_region,
    }
}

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

#[test]
fn differential_delta_matches_fresh_snapshot() -> Result<(), ProjectionError> {
    let mut initial = ProjectedTree::new();
    initial.insert(make_node(
        0,
        NO_PARENT_SLOT,
        "document",
        "Root",
        None,
        false,
    ));
    initial.insert(make_node(1, 0, "group", "Header", None, false));
    initial.insert(make_node(2, 0, "group", "Sidebar", None, false));
    initial.insert(make_node(3, 1, "button", "OldName", None, false));
    initial.insert(make_node(4, 2, "status", "Idle", Some("0"), true));

    let mut journal = StructuralJournal::new();

    // Update existing button name.
    let updated_btn = make_node(3, 1, "button", "NewName", None, false);
    journal.push(DeltaOp::Upsert(updated_btn.clone()))?;

    // Reparent button from Header (1) to Sidebar (2) using computed LCA (0).
    let lca = compute_reparenting_lca(&initial, 1, 2);
    assert_eq!(lca, 0);
    journal.push(DeltaOp::Reparent {
        slot: 3,
        new_parent: 2,
        lca_slot: lca,
    })?;

    // Insert then remove a transient node — cancels before emit.
    journal.record_insert(make_node(99, 1, "note", "Temp", None, false))?;
    journal.record_remove(99)?;

    // Insert a persistent node.
    let new_link = make_node(5, 1, "link", "Docs", Some("/docs"), false);
    journal.record_insert(new_link.clone())?;

    // Remove existing node 4? Instead update its live text, and remove a new node 6.
    journal.record_live_text(4, "Ready".to_owned());

    // Build expected fresh snapshot independently.
    let mut fresh = ProjectedTree::new();
    fresh.insert(make_node(
        0,
        NO_PARENT_SLOT,
        "document",
        "Root",
        None,
        false,
    ));
    fresh.insert(make_node(1, 0, "group", "Header", None, false));
    fresh.insert(make_node(2, 0, "group", "Sidebar", None, false));
    fresh.insert(make_node(3, 2, "button", "NewName", None, false));
    fresh.insert(make_node(4, 2, "status", "Idle", Some("Ready"), true));
    fresh.insert(new_link);

    // Apply journal delta to initial snapshot and assert exact equivalence.
    let delta = journal.drain_delta();
    assert!(
        !delta
            .ops
            .iter()
            .any(|op| matches!(op, DeltaOp::Upsert(n) if n.slot == 99))
    );
    apply_delta(&mut initial, &delta)?;
    assert_eq!(initial, fresh);

    // Remove node 5 in a second delta and verify equivalence again.
    journal.record_remove(5)?;
    fresh.remove(5);
    let delta2 = journal.drain_delta();
    apply_delta(&mut initial, &delta2)?;
    assert_eq!(initial, fresh);
    Ok(())
}

#[test]
fn b10_live_region_alternating_storm_stays_bounded_at_two_entries() {
    let mut journal = StructuralJournal::new();
    for i in 0..10_000_u32 {
        journal.record_live_text(10, format!("tick-a-{i}"));
        journal.record_live_text(20, format!("tick-b-{i}"));
    }

    assert!(!journal.reset_required());
    assert_eq!(journal.structural_len(), 0);
    assert_eq!(journal.live_region_len(), 2);

    let delta = journal.drain_delta();
    assert_eq!(delta.ops.len(), 2);
    assert_eq!(
        delta.ops[0],
        DeltaOp::LiveText {
            slot: 10,
            text: "tick-a-9999".to_owned(),
        }
    );
    assert_eq!(
        delta.ops[1],
        DeltaOp::LiveText {
            slot: 20,
            text: "tick-b-9999".to_owned(),
        }
    );
}

#[test]
fn reverse_aria_invalidation_dirties_dependents_and_ancestors() {
    let mut tree = ProjectedTree::new();
    tree.insert(make_node(
        0,
        NO_PARENT_SLOT,
        "document",
        "Root",
        None,
        false,
    ));
    tree.insert(make_node(1, 0, "form", "Checkout", None, false));
    tree.insert(make_node(2, 1, "textbox", "Email", None, false));
    tree.insert(make_node(3, 1, "label", "Email address", None, false));
    tree.insert(make_node(4, 0, "button", "Help", None, false));

    let mut relations = ReverseRelationCache::new();
    relations.set_targets(2, RelationKind::AriaLabelledBy, [3]);
    relations.set_targets(4, RelationKind::AriaDescribedBy, [3]);

    let mut dirty = CoalescingDirtyMap::default();
    let count = relations.invalidate_target(3, |slot| tree.parent_of(slot), &mut dirty);
    assert_eq!(count, 2);

    let drained = dirty.drain_sorted();
    let slots: Vec<u32> = drained.iter().map(|(s, _)| s.0).collect();
    assert_eq!(slots, vec![0, 1, 2, 4]);
    assert!(
        drained
            .iter()
            .all(|(_, mask)| mask.contains(DirtyMask::ATTRIBUTES))
    );
}
