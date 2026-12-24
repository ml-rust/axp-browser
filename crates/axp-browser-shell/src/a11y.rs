//! AccessKit accessibility tree builder for desktop shell chrome.
//!
//! Projects the canonical [`axp_browser_ui::ControlRegistry`] directly into an
//! [`accesskit::TreeUpdate`] so hit-testing, agent control discovery, and
//! screen readers share a single source of truth.

use accesskit::{NodeId, TreeUpdate};
use axp_browser_ui::{build_accesskit_tree, build_chrome_control_tree, node_id_from_opaque};

use crate::model::ShellState;
use crate::shell::layout::{compute_shell_layout, layout_input_from_shell};

const DEFAULT_WINDOW_ID: u64 = 1;
const DEFAULT_WIDTH: u32 = 1280;
const DEFAULT_HEIGHT: u32 = 720;

/// Compute the deterministic [`NodeId`] for a tab control in the default window.
#[must_use]
pub fn tab_node_id(tab_id: u64) -> NodeId {
    node_id_from_opaque(&axp_browser_ui::opaque_control_id(
        DEFAULT_WINDOW_ID,
        &format!("tab:{tab_id}"),
    ))
}

/// Compute the deterministic [`NodeId`] for an active split-view document pane.
#[must_use]
pub fn pane_node_id(tab_id: u64) -> NodeId {
    node_id_from_opaque(&axp_browser_ui::opaque_control_id(
        DEFAULT_WINDOW_ID,
        &format!("content_pane:{tab_id}"),
    ))
}

/// Build an [`accesskit::TreeUpdate`] for the given window size by projecting
/// the canonical [`axp_browser_ui::ControlRegistry`].
#[must_use]
pub fn build_chrome_a11y_tree_with_size(
    state: &ShellState,
    window_title: &str,
    width: u32,
    height: u32,
) -> TreeUpdate {
    let input = layout_input_from_shell(state);
    let layout = compute_shell_layout(state, width, height);
    let registry = build_chrome_control_tree(&layout, &input);
    build_accesskit_tree(&registry, window_title)
}

/// Build an [`accesskit::TreeUpdate`] describing the window chrome using default dimensions.
#[must_use]
pub fn build_shell_a11y_tree(state: &ShellState, window_title: &str) -> TreeUpdate {
    build_chrome_a11y_tree_with_size(state, window_title, DEFAULT_WIDTH, DEFAULT_HEIGHT)
}

#[cfg(test)]
mod tests {
    use super::*;
    use accesskit::Role;

    #[test]
    fn builds_chrome_tree_with_tabs_omnibox_panes_and_agent_banner() {
        let mut state = ShellState::new("default", Some("https://example.com"));
        state.apply_host_tab_sync(
            &[(42, "Example".to_owned(), "https://example.com".to_owned())],
            Some(42),
        );
        if let Some(ws) = state.active_workspace_mut() {
            ws.tabs[0].agent_active = true;
        }
        let update = build_shell_a11y_tree(&state, "AXP Browser");
        let roles: Vec<(NodeId, Role)> =
            update.nodes.iter().map(|(id, n)| (*id, n.role())).collect();

        assert!(roles.iter().any(|(_, r)| *r == Role::Window));
        assert!(roles.iter().any(|(_, r)| *r == Role::TextInput));
        assert!(roles.contains(&(tab_node_id(42), Role::Tab)));
        assert!(roles.contains(&(pane_node_id(42), Role::Document)));
        assert!(roles.iter().any(|(_, r)| *r == Role::Status));
        assert!(update.tree.is_some());
    }

    #[test]
    fn omits_agent_banner_when_idle() {
        let state = ShellState::new("default", Some("https://example.com"));
        let update = build_shell_a11y_tree(&state, "AXP Browser");
        assert!(!update.nodes.iter().any(|(_, n)| n.role() == Role::Status));
    }

    #[test]
    fn tab_and_pane_node_ids_never_collide_across_large_ids() {
        assert_ne!(tab_node_id(10_000), pane_node_id(0));
        assert_ne!(tab_node_id(20_000), pane_node_id(10_000));
    }
}
