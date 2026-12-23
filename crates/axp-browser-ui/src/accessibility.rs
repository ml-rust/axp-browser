//! Direct AccessKit tree projection from [`ControlRegistry`].
//!
//! Every [`ControlNode`] in the registry produces a corresponding [`accesskit::Node`],
//! ensuring zero drift between hit-testing, agent control discovery, and screen readers.

use accesskit::{Action, Node, NodeId, Rect, Role, TreeId, TreeInfo, TreeUpdate};

use crate::controls::{ControlNode, ControlNodeAction, ControlRegistry};

const ROOT_NODE_ID: NodeId = NodeId(1);

/// Deterministically map an opaque control ID to a non-zero [`NodeId`] distinct from `ROOT_NODE_ID`.
#[must_use]
pub fn node_id_from_opaque(id: &str) -> NodeId {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in id.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    if hash <= 1 {
        NodeId(hash.wrapping_add(2))
    } else {
        NodeId(hash)
    }
}

fn role_from_control(role: &str) -> Role {
    match role {
        "tab" => Role::Tab,
        "tablist" => Role::TabList,
        "textbox" => Role::TextInput,
        "button" => Role::Button,
        "menuitem" => Role::MenuItem,
        "region" => Role::Region,
        "document" => Role::Document,
        "status" => Role::Status,
        _ => Role::GenericContainer,
    }
}

fn project_node(ctrl: &ControlNode) -> Node {
    let mut node = Node::new(role_from_control(&ctrl.role));
    node.set_label(ctrl.name.clone());
    node.set_bounds(Rect {
        x0: f64::from(ctrl.bounds.x),
        y0: f64::from(ctrl.bounds.y),
        x1: f64::from(ctrl.bounds.x.saturating_add(ctrl.bounds.width)),
        y1: f64::from(ctrl.bounds.y.saturating_add(ctrl.bounds.height)),
    });
    if let Some(val) = &ctrl.value {
        node.set_value(val.clone());
    }
    if let Some(selected) = ctrl.selected {
        node.set_selected(selected);
    }
    if let Some(expanded) = ctrl.expanded {
        node.set_expanded(expanded);
    }
    if !ctrl.enabled {
        node.set_disabled();
    }
    for action in &ctrl.actions {
        match action {
            ControlNodeAction::Activate
            | ControlNodeAction::Toggle
            | ControlNodeAction::Dismiss => {
                node.add_action(Action::Click);
            }
            ControlNodeAction::Focus => node.add_action(Action::Focus),
            ControlNodeAction::SetValue => node.add_action(Action::SetValue),
            ControlNodeAction::SecondaryClick => node.add_action(Action::ShowContextMenu),
            ControlNodeAction::Hover
            | ControlNodeAction::DoubleClick
            | ControlNodeAction::Scroll
            | ControlNodeAction::Drag => {}
        }
    }
    node
}

/// Build an [`accesskit::TreeUpdate`] projecting every [`ControlNode`] in `registry`
/// directly into an [`accesskit::Node`] with 1:1 parity.
#[must_use]
pub fn build_accesskit_tree(registry: &ControlRegistry, window_title: &str) -> TreeUpdate {
    let controls = registry.nodes();
    let mut nodes: Vec<(NodeId, Node)> = Vec::with_capacity(controls.len() + 1);
    let mut root_children: Vec<NodeId> = Vec::with_capacity(controls.len());
    let mut focus = ROOT_NODE_ID;

    for ctrl in controls {
        let nid = node_id_from_opaque(&ctrl.id);
        if ctrl.focused {
            focus = nid;
        }
        root_children.push(nid);
        nodes.push((nid, project_node(ctrl)));
    }

    let mut root = Node::new(Role::Window);
    root.set_label(window_title.to_owned());
    root.set_children(root_children);
    nodes.insert(0, (ROOT_NODE_ID, root));

    TreeUpdate {
        nodes,
        tree: Some(TreeInfo::new(ROOT_NODE_ID)),
        tree_id: TreeId::ROOT,
        focus,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::controls::build_chrome_control_tree;
    use crate::layout::{
        DevToolsTab, LayoutInput, SidebarMode, TabLayoutItem, compute_chrome_layout,
    };
    use crate::layout_types::ProfileRowInput;

    #[test]
    fn tree_update_emits_every_interactive_control() {
        let input = LayoutInput {
            window_id: 1,
            sidebar_mode: SidebarMode::VerticalExpanded,
            tabs: vec![
                TabLayoutItem {
                    tab_id: 1,
                    title: "Home".to_owned(),
                    url: "https://example.com".to_owned(),
                    active: true,
                    agent_active: true,
                },
                TabLayoutItem {
                    tab_id: 2,
                    title: "Docs".to_owned(),
                    url: "https://docs.example.com".to_owned(),
                    active: false,
                    agent_active: false,
                },
            ],
            show_home_button: true,
            omnibox_text: "https://example.com".to_owned(),
            omnibox_focused: true,
            active_profile_name: "Default".to_owned(),
            profile_switcher_open: true,
            profile_rows: vec![ProfileRowInput {
                id: "work".to_owned(),
                name: "Work".to_owned(),
            }],
            devtools_open: true,
            devtools_active_tab: DevToolsTab::Dom,
            ..LayoutInput::default()
        };
        let layout = compute_chrome_layout(&input, 1280, 800);
        let reg = build_chrome_control_tree(&layout, &input);
        let update = build_accesskit_tree(&reg, "axp-browser");

        // 1:1 count parity: root window node + every ControlNode in registry.
        assert_eq!(update.nodes.len(), reg.len() + 1);

        let root = update
            .nodes
            .iter()
            .find(|(id, _)| *id == ROOT_NODE_ID)
            .map(|(_, n)| n)
            .expect("root window node present");
        assert_eq!(root.role(), Role::Window);
        assert_eq!(root.label(), Some("axp-browser"));
        assert_eq!(root.children().len(), reg.len());

        for ctrl in reg.nodes() {
            let expected_id = node_id_from_opaque(&ctrl.id);
            let (_, node) = update
                .nodes
                .iter()
                .find(|(id, _)| *id == expected_id)
                .expect("every control node emitted in TreeUpdate");
            assert_eq!(node.label(), Some(ctrl.name.as_str()));
            assert_eq!(node.role(), role_from_control(&ctrl.role));
            let expected_rect = Rect {
                x0: f64::from(ctrl.bounds.x),
                y0: f64::from(ctrl.bounds.y),
                x1: f64::from(ctrl.bounds.x.saturating_add(ctrl.bounds.width)),
                y1: f64::from(ctrl.bounds.y.saturating_add(ctrl.bounds.height)),
            };
            assert_eq!(node.bounds(), Some(expected_rect));
            if ctrl.focused {
                assert_eq!(update.focus, expected_id);
            }
        }
    }
}
