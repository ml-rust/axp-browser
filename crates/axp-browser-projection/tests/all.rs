//! Consolidated integration smoke tests for `axp-browser-projection`.

use axp_browser_projection::{
    CoalescingDirtyMap, DeltaOp, DirtyMask, MAX_QUERY_PREDICATES, NO_PARENT_SLOT, ProjectedItem,
    ProjectedNode, ProjectedTree, ProjectionError, ProjectionLifecycle, ProjectionPhase, QueryOp,
    QueryPredicate, RelationKind, ReverseRelationCache, SemanticQuery, SlotIndex,
    StructuralJournal, apply_delta, compute_reparenting_lca, execute_query,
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

fn sample_query_items() -> Vec<ProjectedItem> {
    let mut item1 = ProjectedItem {
        slot_index: 1,
        generation: 1,
        role: "row".to_owned(),
        name: "Alpha Bearing".to_owned(),
        value: Some("42.5".to_owned()),
        text: Some("In stock".to_owned()),
        live_region: false,
        enabled: Some(true),
        focused: Some(false),
        selected: Some(true),
        expanded: None,
        attributes: std::collections::BTreeMap::new(),
    };
    item1
        .attributes
        .insert("price".to_owned(), "19.99".to_owned());
    item1
        .attributes
        .insert("sku".to_owned(), "SKU-001".to_owned());

    let mut item2 = ProjectedItem {
        slot_index: 2,
        generation: 3,
        role: "row".to_owned(),
        name: "Beta Gasket".to_owned(),
        value: Some("100".to_owned()),
        text: Some("Low stock".to_owned()),
        live_region: false,
        enabled: Some(true),
        focused: Some(true),
        selected: Some(false),
        expanded: Some(true),
        attributes: std::collections::BTreeMap::new(),
    };
    item2
        .attributes
        .insert("price".to_owned(), "50.00".to_owned());
    item2
        .attributes
        .insert("sku".to_owned(), "SKU-002".to_owned());

    let mut item3 = ProjectedItem {
        slot_index: 3,
        generation: 1,
        role: "row".to_owned(),
        name: "Gamma Bearing".to_owned(),
        value: None,
        text: Some("Backorder".to_owned()),
        live_region: false,
        enabled: Some(false),
        focused: None,
        selected: None,
        expanded: None,
        attributes: std::collections::BTreeMap::new(),
    };
    item3
        .attributes
        .insert("price".to_owned(), "120.5".to_owned());

    let item4 = ProjectedItem {
        slot_index: 4,
        generation: 2,
        role: "button".to_owned(),
        name: "Submit Order".to_owned(),
        value: None,
        text: None,
        live_region: false,
        enabled: Some(true),
        focused: Some(false),
        selected: Some(false),
        expanded: Some(false),
        attributes: std::collections::BTreeMap::new(),
    };

    vec![item1, item2, item3, item4]
}

#[test]
fn query_planner_filters_eq_contains_numeric_exists_and_select() -> Result<(), ProjectionError> {
    let items = sample_query_items();

    // Eq + numeric Lt + select projection.
    let res = execute_query(
        &items,
        &SemanticQuery {
            role: Some("ROW".to_owned()),
            name_contains: None,
            predicates: vec![
                QueryPredicate {
                    field: "sku".to_owned(),
                    op: QueryOp::Eq,
                    value: "SKU-001".to_owned(),
                },
                QueryPredicate {
                    field: "price".to_owned(),
                    op: QueryOp::Lt,
                    value: "25".to_owned(),
                },
            ],
            select: vec!["name".to_owned(), "price".to_owned(), "enabled".to_owned()],
            limit: 10,
        },
    )?;
    assert!(!res.truncated);
    assert_eq!(res.rows.len(), 1);
    assert_eq!(res.rows[0].slot_index, 1);
    assert_eq!(res.rows[0].generation, 1);
    assert_eq!(res.rows[0].fields.len(), 3);
    assert_eq!(
        res.rows[0].fields.get("name").map(String::as_str),
        Some("Alpha Bearing")
    );
    assert_eq!(
        res.rows[0].fields.get("price").map(String::as_str),
        Some("19.99")
    );
    assert_eq!(
        res.rows[0].fields.get("enabled").map(String::as_str),
        Some("true")
    );

    // Contains + numeric Gte.
    let gte_res = execute_query(
        &items,
        &SemanticQuery {
            role: None,
            name_contains: Some("bearing".to_owned()),
            predicates: vec![
                QueryPredicate {
                    field: "text".to_owned(),
                    op: QueryOp::Contains,
                    value: "BACK".to_owned(),
                },
                QueryPredicate {
                    field: "price".to_owned(),
                    op: QueryOp::Gte,
                    value: "120.5".to_owned(),
                },
            ],
            select: vec!["role".to_owned(), "name".to_owned()],
            limit: 10,
        },
    )?;
    assert_eq!(gte_res.rows.len(), 1);
    assert_eq!(gte_res.rows[0].slot_index, 3);
    assert!(!gte_res.truncated);

    // Exists filter on optional `value`.
    let exists_res = execute_query(
        &items,
        &SemanticQuery {
            role: None,
            name_contains: None,
            predicates: vec![QueryPredicate {
                field: "value".to_owned(),
                op: QueryOp::Exists,
                value: String::new(),
            }],
            select: vec!["name".to_owned(), "value".to_owned()],
            limit: 10,
        },
    )?;
    assert_eq!(exists_res.rows.len(), 2);
    assert!(!exists_res.truncated);
    Ok(())
}

#[test]
fn query_planner_rejects_nan_infinity_and_excess_predicates() {
    let items = sample_query_items();

    for bad in ["NaN", "inf", "-inf", "abc"] {
        let err = execute_query(
            &items,
            &SemanticQuery {
                predicates: vec![QueryPredicate {
                    field: "price".to_owned(),
                    op: QueryOp::Gt,
                    value: bad.to_owned(),
                }],
                limit: 10,
                ..SemanticQuery::default()
            },
        );
        assert!(matches!(
            err,
            Err(ProjectionError::InvalidQueryPredicate { .. })
        ));
    }

    let too_many: Vec<QueryPredicate> = (0..=MAX_QUERY_PREDICATES)
        .map(|i| QueryPredicate {
            field: format!("k{i}"),
            op: QueryOp::Exists,
            value: String::new(),
        })
        .collect();
    let err = execute_query(
        &items,
        &SemanticQuery {
            predicates: too_many,
            limit: 10,
            ..SemanticQuery::default()
        },
    );
    assert_eq!(
        err,
        Err(ProjectionError::TooManyPredicates {
            max: MAX_QUERY_PREDICATES,
            actual: MAX_QUERY_PREDICATES + 1,
        })
    );
}

#[test]
fn query_planner_limit_and_truncated_exactness() -> Result<(), ProjectionError> {
    let items = sample_query_items();

    // Exactly 3 rows match role="row"; limit=3 must report truncated=false.
    let exact = execute_query(
        &items,
        &SemanticQuery {
            role: Some("row".to_owned()),
            limit: 3,
            ..SemanticQuery::default()
        },
    )?;
    assert_eq!(exact.rows.len(), 3);
    assert!(!exact.truncated);
    assert_eq!(exact.scanned, 4);

    // With limit=2, scanning stops as soon as the 3rd matching row is seen.
    let trunc = execute_query(
        &items,
        &SemanticQuery {
            role: Some("row".to_owned()),
            limit: 2,
            ..SemanticQuery::default()
        },
    )?;
    assert_eq!(trunc.rows.len(), 2);
    assert!(trunc.truncated);
    assert_eq!(trunc.scanned, 3);
    Ok(())
}
