//! Three-inventory reconciler verifying 1:1 parity across `ChromeHitTarget` layout regions,
//! [`ControlRegistry`] nodes, and projected `accesskit::TreeUpdate` nodes.

use std::collections::BTreeSet;

use accesskit::NodeId;
use serde::{Deserialize, Serialize};

use crate::accessibility::{build_accesskit_tree, node_id_from_opaque};
use crate::controls::{
    ControlRegistry, build_chrome_control_tree, command_for_hit, opaque_control_id,
};
use crate::layout::{hit_test_chrome, toolbar_overflow_button_rect};
use crate::layout_toolbar::{chrome_toolbar_rects, tab_close_button_rect};
use crate::layout_types::{ChromeHitTarget, ChromeLayout, LayoutInput, PixelRect};

const ACCESSKIT_ROOT_NODE_ID: NodeId = NodeId(1);

/// Discrepancy category reported by [`reconcile_chrome_inventories`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiscrepancyKind {
    /// Interactive `ChromeHitTarget` region absent from `ControlRegistry`.
    UnmappedControl,
    /// `ControlNode` lacks a canonical `UiCommand` mapping.
    MissingCommand,
    /// `ControlNode` missing from `accesskit::TreeUpdate`, or extra orphan `NodeId` present.
    OrphanA11yNode,
    /// Center-point `hit_test_chrome` and `ControlRegistry::hit_test` disagree on command.
    HitTestMismatch,
}

/// Single finding emitted by [`reconcile_chrome_inventories`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InventoryDiscrepancy {
    /// Category of mismatch.
    pub kind: DiscrepancyKind,
    /// Control key, opaque ID, or `NodeId` hex string identifying the item.
    pub subject: String,
    /// Concise explanation for diagnostics.
    pub detail: String,
}

/// Aggregate result of reconciling layout hit targets, controls, and AccessKit nodes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InventoryReconciliationReport {
    /// Number of interactive `ChromeHitTarget` regions discovered in `ChromeLayout`.
    pub hit_target_count: usize,
    /// Number of `ControlNode` entries emitted by `build_chrome_control_tree`.
    pub control_count: usize,
    /// Number of non-root `accesskit::Node` entries emitted by `build_accesskit_tree`.
    pub a11y_node_count: usize,
    /// Interactive hit-target regions with no matching `ControlNode`.
    pub unmapped_controls: Vec<String>,
    /// Extra `NodeId`s in `TreeUpdate` not backed by a `ControlNode`, or missing projections.
    pub orphan_a11y_nodes: Vec<String>,
    /// Controls lacking a canonical `command` string.
    pub missing_command_controls: Vec<String>,
    /// Structured findings across all three inventories.
    pub discrepancies: Vec<InventoryDiscrepancy>,
    /// True when all counts match and all defect vectors are empty.
    pub passed: bool,
}

struct InteractiveRegion {
    key: String,
    expected_cmd: &'static str,
    hit_target: Option<ChromeHitTarget>,
}

fn push_if_non_empty(
    out: &mut Vec<InteractiveRegion>,
    rect: PixelRect,
    key: String,
    expected_cmd: &'static str,
    hit_target: Option<ChromeHitTarget>,
) {
    if rect.is_non_empty() {
        out.push(InteractiveRegion {
            key,
            expected_cmd,
            hit_target,
        });
    }
}

fn push_toolbar_regions(
    regions: &mut Vec<InteractiveRegion>,
    layout: &ChromeLayout,
    input: &LayoutInput,
) {
    let rects = chrome_toolbar_rects(layout, input.show_home_button);
    let menu_rect = rects
        .app_menu
        .or_else(|| toolbar_overflow_button_rect(layout, input.show_home_button));
    let entries: [(
        &str,
        &'static str,
        Option<PixelRect>,
        Option<ChromeHitTarget>,
    ); 15] = [
        ("nav.back", "nav.back", rects.back, None),
        ("nav.forward", "nav.forward", rects.forward, None),
        ("nav.reload", "nav.reload", rects.reload, None),
        (
            "nav.home",
            "tabs.navigate_home",
            rects.home,
            Some(ChromeHitTarget::Home),
        ),
        (
            "site.identity",
            "ui.site_identity.toggle",
            rects.site_identity,
            None,
        ),
        (
            "bookmark.star",
            "bookmarks.toggle",
            rects.bookmark_star,
            None,
        ),
        (
            "split.toggle",
            "ui.split_pane.toggle",
            rects.split_pane,
            None,
        ),
        (
            "extensions.button",
            "app.open_internal",
            rects.extensions,
            None,
        ),
        ("menu.overflow", "ui.menu.toggle", menu_rect, None),
        (
            "sidebar.toggle",
            "ui.sidebar.toggle_mode",
            rects.sidebar_toggle,
            Some(ChromeHitTarget::LayoutToggle),
        ),
        (
            "space.switcher",
            "ui.space_switcher.toggle",
            rects.space_switcher,
            None,
        ),
        (
            "dock.overview",
            "app.open_internal",
            rects.dock_overview,
            None,
        ),
        (
            "dock.bookmarks",
            "app.open_internal",
            rects.dock_bookmarks,
            None,
        ),
        (
            "dock.downloads",
            "app.open_internal",
            rects.dock_downloads,
            None,
        ),
        (
            "dock.settings",
            "app.open_internal",
            rects.dock_settings,
            Some(ChromeHitTarget::SettingsButton),
        ),
    ];
    for (key, cmd, rect, hit) in entries {
        if let Some(rect) = rect {
            push_if_non_empty(regions, rect, key.to_owned(), cmd, hit);
        }
    }
}

fn enumerate_hit_targets(layout: &ChromeLayout, input: &LayoutInput) -> Vec<InteractiveRegion> {
    let mut regions = Vec::new();
    for (id, rect) in &layout.profile_switcher_rows {
        let target = ChromeHitTarget::ProfileSwitcherItem(id.clone());
        push_if_non_empty(
            &mut regions,
            *rect,
            format!("profile_row:{id}"),
            "profiles.switch",
            Some(target),
        );
    }
    push_toolbar_regions(&mut regions, layout, input);
    push_if_non_empty(
        &mut regions,
        layout.new_tab_button,
        "new_tab_button".to_owned(),
        "tabs.create",
        Some(ChromeHitTarget::NewTabButton),
    );
    push_if_non_empty(
        &mut regions,
        layout.profile_button,
        "profile_button".to_owned(),
        "ui.profile_switcher.toggle",
        Some(ChromeHitTarget::ProfileButton),
    );
    for (tab_id, rect) in &layout.tab_rects {
        if let Some(close_rect) = tab_close_button_rect(*rect) {
            push_if_non_empty(
                &mut regions,
                close_rect,
                format!("tabs.close.{tab_id}"),
                "tabs.close",
                None,
            );
        }
        push_if_non_empty(
            &mut regions,
            *rect,
            format!("tab:{tab_id}"),
            "tabs.activate",
            Some(ChromeHitTarget::Tab(*tab_id)),
        );
    }
    push_if_non_empty(
        &mut regions,
        layout.omnibox,
        "omnibox".to_owned(),
        "omnibox.focus",
        Some(ChromeHitTarget::Omnibox),
    );
    if let Some(rect) = layout.takeover_banner {
        for key in ["takeover_button", "takeover_banner"] {
            push_if_non_empty(
                &mut regions,
                rect,
                key.to_owned(),
                "control.takeover_human",
                Some(ChromeHitTarget::TakeoverBanner),
            );
        }
    }
    for (tab, rect) in &layout.devtools_tab_rects {
        push_if_non_empty(
            &mut regions,
            *rect,
            format!("devtools_tab:{}", tab.label()),
            "devtools.select_tab",
            Some(ChromeHitTarget::DevToolsTab(*tab)),
        );
    }
    if let Some(rect) = layout.devtools_dock {
        push_if_non_empty(
            &mut regions,
            rect,
            "devtools_body".to_owned(),
            "devtools.focus",
            Some(ChromeHitTarget::DevToolsBody),
        );
    }
    for (tab_id, rect) in &layout.panes {
        push_if_non_empty(
            &mut regions,
            *rect,
            format!("content_pane:{tab_id}"),
            "pane.focus",
            Some(ChromeHitTarget::ContentPane {
                tab_id: *tab_id,
                local_x: 0.0,
                local_y: 0.0,
            }),
        );
    }
    regions
}

fn check_controls_and_hit_tests(
    layout: &ChromeLayout,
    input: &LayoutInput,
    registry: &ControlRegistry,
    regions: &[InteractiveRegion],
    unmapped_controls: &mut Vec<String>,
    missing_command_controls: &mut Vec<String>,
    discrepancies: &mut Vec<InventoryDiscrepancy>,
) {
    for region in regions {
        let expected_id = opaque_control_id(input.window_id, &region.key);
        let expected_cmd = region
            .hit_target
            .as_ref()
            .and_then(command_for_hit)
            .map_or(region.expected_cmd, |c| c.canonical_name());
        match registry.find_by_id(&expected_id) {
            None => {
                unmapped_controls.push(region.key.clone());
                discrepancies.push(InventoryDiscrepancy {
                    kind: DiscrepancyKind::UnmappedControl,
                    subject: region.key.clone(),
                    detail: format!("hit target missing from ControlRegistry ({expected_id})"),
                });
            }
            Some(node) => {
                if node.command.as_deref() != Some(expected_cmd) {
                    missing_command_controls.push(node.id.clone());
                    discrepancies.push(InventoryDiscrepancy {
                        kind: DiscrepancyKind::MissingCommand,
                        subject: node.id.clone(),
                        detail: format!(
                            "expected command {expected_cmd:?}, found {:?}",
                            node.command
                        ),
                    });
                }
                if region.hit_target.is_some() {
                    let (cx, cy) = node.bounds.center();
                    let layout_hit = hit_test_chrome(layout, cx, cy);
                    let layout_cmd = command_for_hit(&layout_hit).map(|c| c.canonical_name());
                    let reg_cmd = registry.hit_test(cx, cy).and_then(|n| n.command.as_deref());
                    if layout_cmd != reg_cmd {
                        discrepancies.push(InventoryDiscrepancy {
                            kind: DiscrepancyKind::HitTestMismatch,
                            subject: node.id.clone(),
                            detail: format!(
                                "center ({cx}, {cy}): hit_test_chrome={layout_cmd:?} vs registry={reg_cmd:?}"
                            ),
                        });
                    }
                }
            }
        }
    }

    for node in registry.nodes() {
        if node.command.is_none() && !missing_command_controls.contains(&node.id) {
            missing_command_controls.push(node.id.clone());
            discrepancies.push(InventoryDiscrepancy {
                kind: DiscrepancyKind::MissingCommand,
                subject: node.id.clone(),
                detail: "control node has no canonical command".to_owned(),
            });
        }
    }
}

fn check_a11y_parity(
    registry: &ControlRegistry,
    a11y_ids: &BTreeSet<u64>,
    orphan_a11y_nodes: &mut Vec<String>,
    discrepancies: &mut Vec<InventoryDiscrepancy>,
) {
    let expected_ids: BTreeSet<u64> = registry
        .nodes()
        .iter()
        .map(|node| node_id_from_opaque(&node.id).0)
        .collect();

    for raw_id in expected_ids.difference(a11y_ids) {
        let hex = format!("0x{raw_id:016x}");
        orphan_a11y_nodes.push(hex.clone());
        discrepancies.push(InventoryDiscrepancy {
            kind: DiscrepancyKind::OrphanA11yNode,
            subject: hex,
            detail: "control node missing from accesskit::TreeUpdate".to_owned(),
        });
    }
    for raw_id in a11y_ids.difference(&expected_ids) {
        let hex = format!("0x{raw_id:016x}");
        orphan_a11y_nodes.push(hex.clone());
        discrepancies.push(InventoryDiscrepancy {
            kind: DiscrepancyKind::OrphanA11yNode,
            subject: hex,
            detail: "extra accesskit::Node not backed by ControlRegistry".to_owned(),
        });
    }
}

fn reconcile_with_inventories(
    layout: &ChromeLayout,
    input: &LayoutInput,
    registry: &ControlRegistry,
    a11y_ids: &BTreeSet<u64>,
) -> InventoryReconciliationReport {
    let regions = enumerate_hit_targets(layout, input);
    let mut unmapped_controls = Vec::new();
    let mut orphan_a11y_nodes = Vec::new();
    let mut missing_command_controls = Vec::new();
    let mut discrepancies = Vec::new();

    check_controls_and_hit_tests(
        layout,
        input,
        registry,
        &regions,
        &mut unmapped_controls,
        &mut missing_command_controls,
        &mut discrepancies,
    );
    check_a11y_parity(
        registry,
        a11y_ids,
        &mut orphan_a11y_nodes,
        &mut discrepancies,
    );

    let hit_target_count = regions.len();
    let control_count = registry.len();
    let a11y_node_count = a11y_ids.len();
    let passed = unmapped_controls.is_empty()
        && orphan_a11y_nodes.is_empty()
        && missing_command_controls.is_empty()
        && discrepancies.is_empty()
        && hit_target_count == control_count
        && control_count == a11y_node_count;

    InventoryReconciliationReport {
        hit_target_count,
        control_count,
        a11y_node_count,
        unmapped_controls,
        orphan_a11y_nodes,
        missing_command_controls,
        discrepancies,
        passed,
    }
}

/// Reconcile interactive `ChromeHitTarget`s, `ControlRegistry`, and `accesskit::TreeUpdate`.
#[must_use]
pub fn reconcile_chrome_inventories(
    layout: &ChromeLayout,
    input: &LayoutInput,
    window_title: &str,
) -> InventoryReconciliationReport {
    let registry = build_chrome_control_tree(layout, input);
    let tree = build_accesskit_tree(&registry, window_title);
    let a11y_ids: BTreeSet<u64> = tree
        .nodes
        .iter()
        .filter_map(|(id, _)| (*id != ACCESSKIT_ROOT_NODE_ID).then_some(id.0))
        .collect();
    reconcile_with_inventories(layout, input, &registry, &a11y_ids)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::compute_chrome_layout;
    use crate::layout_types::{ProfileRowInput, SidebarMode, TabLayoutItem};

    fn base_input() -> LayoutInput {
        LayoutInput {
            window_id: 1,
            tabs: vec![TabLayoutItem {
                tab_id: 1,
                title: "Home".to_owned(),
                url: String::new(),
                active: true,
                agent_active: false,
            }],
            ..LayoutInput::default()
        }
    }

    #[test]
    fn reconcile_default_layout_passes() {
        let input = base_input();
        let layout = compute_chrome_layout(&input, 1280, 800);
        let report = reconcile_chrome_inventories(&layout, &input, "axp-browser");
        assert!(
            report.passed,
            "unexpected discrepancies: {:?}",
            report.discrepancies
        );
        assert_eq!(report.hit_target_count, report.control_count);
        assert_eq!(report.control_count, report.a11y_node_count);
    }

    #[test]
    fn reconcile_devtools_open_layout_passes() {
        let mut input = base_input();
        input.devtools_open = true;
        let layout = compute_chrome_layout(&input, 1280, 800);
        let report = reconcile_chrome_inventories(&layout, &input, "axp-browser");
        assert!(
            report.passed,
            "unexpected discrepancies: {:?}",
            report.discrepancies
        );
    }

    #[test]
    fn reconcile_profile_switcher_open_layout_passes() {
        let mut input = base_input();
        input.profile_switcher_open = true;
        input.profile_rows = vec![
            ProfileRowInput {
                id: "default".to_owned(),
                name: "Default".to_owned(),
            },
            ProfileRowInput {
                id: "work".to_owned(),
                name: "Work".to_owned(),
            },
        ];
        let layout = compute_chrome_layout(&input, 1280, 800);
        let report = reconcile_chrome_inventories(&layout, &input, "axp-browser");
        assert!(
            report.passed,
            "unexpected discrepancies: {:?}",
            report.discrepancies
        );
    }

    #[test]
    fn reconcile_takeover_banner_active_layout_passes() {
        let mut input = base_input();
        input.tabs[0].agent_active = true;
        input.show_home_button = true;
        let layout = compute_chrome_layout(&input, 1280, 800);
        let report = reconcile_chrome_inventories(&layout, &input, "axp-browser");
        assert!(
            report.passed,
            "unexpected discrepancies: {:?}",
            report.discrepancies
        );
    }

    #[test]
    fn reconcile_all_sidebar_modes_pass() {
        for mode in [
            SidebarMode::VerticalExpanded,
            SidebarMode::VerticalCompact,
            SidebarMode::TopTabStrip,
            SidebarMode::AutoHide,
        ] {
            let mut input = base_input();
            input.sidebar_mode = mode;
            let layout = compute_chrome_layout(&input, 1280, 800);
            let report = reconcile_chrome_inventories(&layout, &input, "axp-browser");
            assert!(
                report.passed,
                "mode {mode:?} failed: {:?}",
                report.discrepancies
            );
        }
    }

    #[test]
    fn reconcile_detects_missing_command_and_orphan_a11y() {
        let input = base_input();
        let layout = compute_chrome_layout(&input, 1280, 800);
        let mut registry = ControlRegistry::new();
        let mut nodes = build_chrome_control_tree(&layout, &input).nodes().to_vec();
        nodes[0].command = None;
        for node in nodes {
            registry.push(node);
        }
        let mut a11y_ids: BTreeSet<u64> = registry
            .nodes()
            .iter()
            .map(|n| node_id_from_opaque(&n.id).0)
            .collect();
        a11y_ids.insert(0xDEAD_BEEF);

        let report = reconcile_with_inventories(&layout, &input, &registry, &a11y_ids);
        assert!(!report.passed);
        assert!(!report.missing_command_controls.is_empty());
        assert!(!report.orphan_a11y_nodes.is_empty());
        assert!(
            report
                .discrepancies
                .iter()
                .any(|d| d.kind == DiscrepancyKind::MissingCommand)
        );
        assert!(
            report
                .discrepancies
                .iter()
                .any(|d| d.kind == DiscrepancyKind::OrphanA11yNode)
        );
    }
}
