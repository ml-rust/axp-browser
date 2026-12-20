//! AccessKit accessibility tree builder for desktop shell chrome.

use accesskit::{Node, NodeId, Role, TreeId, TreeInfo, TreeUpdate};

use crate::model::{PaneRect, ShellState};

const ROOT_NODE_ID: NodeId = NodeId(1);
const SIDEBAR_NODE_ID: NodeId = NodeId(2);
const OMNIBOX_NODE_ID: NodeId = NodeId(3);
const BANNER_NODE_ID: NodeId = NodeId(4);
const TAB_TAG: u64 = 1 << 62;
const PANE_TAG: u64 = 2 << 62;
const ID_MASK: u64 = (1 << 62) - 1;

/// Compute the deterministic [`NodeId`] for a sidebar tab item.
#[must_use]
pub const fn tab_node_id(tab_id: u64) -> NodeId {
    NodeId(TAB_TAG | (tab_id & ID_MASK))
}

/// Compute the deterministic [`NodeId`] for an active split-view document pane.
#[must_use]
pub const fn pane_node_id(tab_id: u64) -> NodeId {
    NodeId(PANE_TAG | (tab_id & ID_MASK))
}

/// Build an [`accesskit::TreeUpdate`] describing the window root, sidebar tab list,
/// omnibox, active document panes, and agent-takeover status banner.
#[must_use]
pub fn build_chrome_a11y_tree(state: &ShellState, window_title: &str) -> TreeUpdate {
    let mut nodes: Vec<(NodeId, Node)> = Vec::new();
    let mut root_children: Vec<NodeId> = vec![SIDEBAR_NODE_ID, OMNIBOX_NODE_ID];

    let mut tab_children: Vec<NodeId> = Vec::new();
    let mut active_tab_node = OMNIBOX_NODE_ID;
    let mut any_agent_active = false;

    if let Some(ws) = state.active_workspace() {
        for tab in &ws.tabs {
            let nid = tab_node_id(tab.tab_id);
            let mut tab_node = Node::new(Role::Tab);
            tab_node.set_label(tab.title.clone());
            tab_node.set_value(tab.url.clone());
            if ws.active_tab_id == Some(tab.tab_id) {
                tab_node.set_selected(true);
                active_tab_node = nid;
            }
            if tab.agent_active {
                any_agent_active = true;
            }
            tab_children.push(nid);
            nodes.push((nid, tab_node));
        }

        let bounds = PaneRect {
            x: 0.0,
            y: 0.0,
            width: 1.0,
            height: 1.0,
        };
        let pane_ids: Vec<u64> = match &ws.split_layout {
            Some(tree) => tree
                .layout_rects(bounds)
                .into_iter()
                .map(|(id, _)| id)
                .collect(),
            None => ws.active_tab_id.into_iter().collect(),
        };
        for tid in pane_ids {
            let pnid = pane_node_id(tid);
            let mut pane_node = Node::new(Role::Document);
            let label = ws
                .tabs
                .iter()
                .find(|t| t.tab_id == tid)
                .map_or_else(|| format!("Tab {tid}"), |t| t.title.clone());
            pane_node.set_label(label);
            root_children.push(pnid);
            nodes.push((pnid, pane_node));
        }
    }

    if any_agent_active {
        let mut banner = Node::new(Role::Status);
        banner.set_label("Agent active — click Take Over to assume direct control");
        root_children.push(BANNER_NODE_ID);
        nodes.push((BANNER_NODE_ID, banner));
    }

    let mut sidebar = Node::new(Role::TabList);
    sidebar.set_label("Tabs");
    sidebar.set_children(tab_children);
    nodes.push((SIDEBAR_NODE_ID, sidebar));

    let mut omnibox = Node::new(Role::TextInput);
    omnibox.set_label("Address Bar");
    omnibox.set_value(state.omnibox.text.clone());
    nodes.push((OMNIBOX_NODE_ID, omnibox));

    let focus = if state.omnibox.focused {
        OMNIBOX_NODE_ID
    } else {
        active_tab_node
    };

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

    #[test]
    fn builds_chrome_tree_with_tabs_omnibox_panes_and_agent_banner() {
        let mut state = ShellState::new("default", Some("https://example.com"));
        if let Some(ws) = state.active_workspace_mut() {
            ws.tabs[0].agent_active = true;
        }
        let update = build_chrome_a11y_tree(&state, "AXP Browser");
        let roles: Vec<(NodeId, Role)> =
            update.nodes.iter().map(|(id, n)| (*id, n.role())).collect();

        assert!(roles.contains(&(ROOT_NODE_ID, Role::Window)));
        assert!(roles.contains(&(SIDEBAR_NODE_ID, Role::TabList)));
        assert!(roles.contains(&(OMNIBOX_NODE_ID, Role::TextInput)));
        assert!(roles.contains(&(tab_node_id(1), Role::Tab)));
        assert!(roles.contains(&(pane_node_id(1), Role::Document)));
        assert!(roles.contains(&(BANNER_NODE_ID, Role::Status)));
        assert!(update.tree.is_some());
    }

    #[test]
    fn omits_agent_banner_when_idle() {
        let state = ShellState::new("default", Some("https://example.com"));
        let update = build_chrome_a11y_tree(&state, "AXP Browser");
        assert!(!update.nodes.iter().any(|(id, _)| *id == BANNER_NODE_ID));
    }

    #[test]
    fn tab_and_pane_node_ids_never_collide_across_large_ids() {
        assert_ne!(tab_node_id(10_000), pane_node_id(0));
        assert_ne!(tab_node_id(20_000), pane_node_id(10_000));
    }
}
