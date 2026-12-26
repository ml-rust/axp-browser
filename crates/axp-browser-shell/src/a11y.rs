//! AccessKit accessibility tree builder and `accesskit_winit` OS adapter integration.
//!
//! Projects the canonical [`axp_browser_ui::ControlRegistry`] directly into an
//! [`accesskit::TreeUpdate`] so hit-testing, agent control discovery, and
//! screen readers share a single source of truth.

use accesskit::{
    Action, ActionData, ActionHandler, ActionRequest, ActivationHandler, DeactivationHandler,
    NodeId, TreeUpdate,
};
use axp_browser_proto::ShellControlCommand;
use axp_browser_ui::{build_accesskit_tree, build_chrome_control_tree, node_id_from_opaque};
use winit::event_loop::{ActiveEventLoop, EventLoopProxy};
use winit::window::{Window, WindowAttributes};

use crate::error::ShellError;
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

/// Compute the deterministic [`NodeId`] for any named chrome control in `window_id`.
#[must_use]
pub fn control_node_id(window_id: u64, key: &str) -> NodeId {
    node_id_from_opaque(&axp_browser_ui::opaque_control_id(window_id, key))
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

/// Return [`WindowAttributes`] configured hidden (`with_visible(false)`) as required before
/// attaching an [`accesskit_winit::Adapter`].
#[must_use]
pub fn hidden_window_attributes(title: &str) -> WindowAttributes {
    WindowAttributes::default()
        .with_title(title)
        .with_visible(false)
}

/// Closure-backed [`ActivationHandler`] for direct `accesskit_winit::Adapter` wiring.
pub struct ShellA11yActivationHandler<F> {
    builder: F,
}

impl<F> ShellA11yActivationHandler<F>
where
    F: FnMut() -> Option<TreeUpdate> + Send + 'static,
{
    /// Wrap `builder` as an AccessKit [`ActivationHandler`].
    #[must_use]
    pub fn new(builder: F) -> Self {
        Self { builder }
    }
}

impl<F> ActivationHandler for ShellA11yActivationHandler<F>
where
    F: FnMut() -> Option<TreeUpdate> + Send + 'static,
{
    fn request_initial_tree(&mut self) -> Option<TreeUpdate> {
        (self.builder)()
    }
}

/// Closure-backed [`ActionHandler`] for direct `accesskit_winit::Adapter` wiring.
pub struct ShellA11yActionHandler<F> {
    handler: F,
}

impl<F> ShellA11yActionHandler<F>
where
    F: FnMut(ActionRequest) + Send + 'static,
{
    /// Wrap `handler` as an AccessKit [`ActionHandler`].
    #[must_use]
    pub fn new(handler: F) -> Self {
        Self { handler }
    }
}

impl<F> ActionHandler for ShellA11yActionHandler<F>
where
    F: FnMut(ActionRequest) + Send + 'static,
{
    fn do_action(&mut self, request: ActionRequest) {
        (self.handler)(request);
    }
}

/// Closure-backed [`DeactivationHandler`] for direct `accesskit_winit::Adapter` wiring.
pub struct ShellA11yDeactivationHandler<F> {
    handler: F,
}

impl<F> ShellA11yDeactivationHandler<F>
where
    F: FnMut() + Send + 'static,
{
    /// Wrap `handler` as an AccessKit [`DeactivationHandler`].
    #[must_use]
    pub fn new(handler: F) -> Self {
        Self { handler }
    }
}

impl<F> DeactivationHandler for ShellA11yDeactivationHandler<F>
where
    F: FnMut() + Send + 'static,
{
    fn deactivate_accessibility(&mut self) {
        (self.handler)();
    }
}

/// Attach an [`accesskit_winit::Adapter`] using an [`EventLoopProxy`], enforcing hidden-first
/// window creation so `accesskit_winit` never panics on an already-visible window.
pub fn create_accesskit_adapter<T>(
    event_loop: &ActiveEventLoop,
    window: &Window,
    proxy: EventLoopProxy<T>,
) -> Result<accesskit_winit::Adapter, ShellError>
where
    T: From<accesskit_winit::Event> + Send + 'static,
{
    if window.is_visible() == Some(true) {
        return Err(ShellError::InvalidState(
            "accesskit_winit::Adapter must be created while the window is hidden".to_owned(),
        ));
    }
    Ok(accesskit_winit::Adapter::with_event_loop_proxy(
        event_loop, window, proxy,
    ))
}

/// Attach an [`accesskit_winit::Adapter`] with direct activation, action, and deactivation
/// handlers while enforcing hidden-first window creation.
pub fn create_accesskit_adapter_direct(
    event_loop: &ActiveEventLoop,
    window: &Window,
    activation: impl ActivationHandler + Send + 'static,
    action: impl ActionHandler + Send + 'static,
    deactivation: impl DeactivationHandler + Send + 'static,
) -> Result<accesskit_winit::Adapter, ShellError> {
    if window.is_visible() == Some(true) {
        return Err(ShellError::InvalidState(
            "accesskit_winit::Adapter must be created while the window is hidden".to_owned(),
        ));
    }
    Ok(accesskit_winit::Adapter::with_direct_handlers(
        event_loop,
        window,
        activation,
        action,
        deactivation,
    ))
}

/// Push a fresh [`TreeUpdate`] to `adapter` only when `a11y_dirty` is set, clearing the flag.
pub fn sync_a11y_tree_if_dirty(
    adapter: &mut accesskit_winit::Adapter,
    a11y_dirty: &mut bool,
    state: &ShellState,
    window_title: &str,
    width: u32,
    height: u32,
) {
    if !*a11y_dirty {
        return;
    }
    *a11y_dirty = false;
    adapter
        .update_if_active(|| build_chrome_a11y_tree_with_size(state, window_title, width, height));
}

/// Result of translating an [`accesskit::ActionRequest`] into an authoritative command
/// or pure view-state transition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum A11yActionOutcome {
    /// Authoritative host command to dispatch over `ControlSender`.
    Command(ShellControlCommand),
    /// Focus the shell omnibox input (pure view state).
    FocusOmnibox,
    /// Update the shell omnibox draft text from assistive technology `SetValue`.
    SetOmniboxText(String),
    /// Scroll the referenced control into view (pure view state).
    ScrollIntoView(NodeId),
    /// Action or target did not match an actionable chrome control.
    Ignored,
}

/// Translate an [`accesskit::ActionRequest`] into an authoritative [`ShellControlCommand`]
/// or pure view-state transition (`FocusOmnibox`, `SetOmniboxText`, `ScrollIntoView`).
#[must_use]
pub fn translate_a11y_action(
    state: &ShellState,
    window_id: u64,
    request: &ActionRequest,
) -> A11yActionOutcome {
    let target = request.target_node;
    if request.action == Action::ScrollIntoView {
        return A11yActionOutcome::ScrollIntoView(target);
    }

    let omnibox_id = control_node_id(window_id, "omnibox");
    if target == omnibox_id {
        return match request.action {
            Action::Focus | Action::Click => A11yActionOutcome::FocusOmnibox,
            Action::SetValue => match &request.data {
                Some(ActionData::Value(val)) => A11yActionOutcome::SetOmniboxText(val.to_string()),
                _ => A11yActionOutcome::Ignored,
            },
            _ => A11yActionOutcome::Ignored,
        };
    }

    if let Some(ws) = state.active_workspace() {
        for tab in &ws.tabs {
            let tab_id = tab.tab_id;
            if target == control_node_id(window_id, &format!("tab:{tab_id}"))
                && matches!(request.action, Action::Click | Action::Focus)
            {
                return A11yActionOutcome::Command(ShellControlCommand::ActivateTab { tab_id });
            }
            if target == control_node_id(window_id, &format!("tab_close:{tab_id}"))
                && request.action == Action::Click
            {
                return A11yActionOutcome::Command(ShellControlCommand::CloseTab { tab_id });
            }
        }
    }

    if request.action != Action::Click {
        return A11yActionOutcome::Ignored;
    }

    if target == control_node_id(window_id, "new_tab") {
        return A11yActionOutcome::Command(ShellControlCommand::CreateTab { url: None });
    }
    if target == control_node_id(window_id, "split_pane") {
        return A11yActionOutcome::Command(ShellControlCommand::ToggleSplitPane { window_id });
    }

    let Some(active_tab_id) = state.active_tab().map(|tab| tab.tab_id) else {
        return A11yActionOutcome::Ignored;
    };

    if target == control_node_id(window_id, "back") {
        A11yActionOutcome::Command(ShellControlCommand::Back {
            tab_id: active_tab_id,
        })
    } else if target == control_node_id(window_id, "forward") {
        A11yActionOutcome::Command(ShellControlCommand::Forward {
            tab_id: active_tab_id,
        })
    } else if target == control_node_id(window_id, "reload") {
        A11yActionOutcome::Command(ShellControlCommand::Reload {
            tab_id: active_tab_id,
        })
    } else if target == control_node_id(window_id, "takeover_button") {
        A11yActionOutcome::Command(ShellControlCommand::TakeOver {
            tab_id: active_tab_id,
        })
    } else {
        A11yActionOutcome::Ignored
    }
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

    #[test]
    fn translates_click_focus_set_value_and_scroll_actions() {
        use accesskit::TreeId;

        let mut state = ShellState::new("default", Some("https://example.com"));
        state.apply_host_tab_sync(
            &[
                (11, "One".to_owned(), "https://one.example".to_owned()),
                (22, "Two".to_owned(), "https://two.example".to_owned()),
            ],
            Some(11),
        );

        let activate = translate_a11y_action(
            &state,
            DEFAULT_WINDOW_ID,
            &ActionRequest {
                action: Action::Click,
                target_tree: TreeId::ROOT,
                target_node: tab_node_id(22),
                data: None,
            },
        );
        assert_eq!(
            activate,
            A11yActionOutcome::Command(ShellControlCommand::ActivateTab { tab_id: 22 })
        );

        let split = translate_a11y_action(
            &state,
            DEFAULT_WINDOW_ID,
            &ActionRequest {
                action: Action::Click,
                target_tree: TreeId::ROOT,
                target_node: control_node_id(DEFAULT_WINDOW_ID, "split_pane"),
                data: None,
            },
        );
        assert_eq!(
            split,
            A11yActionOutcome::Command(ShellControlCommand::ToggleSplitPane {
                window_id: DEFAULT_WINDOW_ID,
            })
        );

        let focus_omni = translate_a11y_action(
            &state,
            DEFAULT_WINDOW_ID,
            &ActionRequest {
                action: Action::Focus,
                target_tree: TreeId::ROOT,
                target_node: control_node_id(DEFAULT_WINDOW_ID, "omnibox"),
                data: None,
            },
        );
        assert_eq!(focus_omni, A11yActionOutcome::FocusOmnibox);

        let set_omni = translate_a11y_action(
            &state,
            DEFAULT_WINDOW_ID,
            &ActionRequest {
                action: Action::SetValue,
                target_tree: TreeId::ROOT,
                target_node: control_node_id(DEFAULT_WINDOW_ID, "omnibox"),
                data: Some(ActionData::Value("https://rust-lang.org".into())),
            },
        );
        assert_eq!(
            set_omni,
            A11yActionOutcome::SetOmniboxText("https://rust-lang.org".to_owned())
        );

        let scroll = translate_a11y_action(
            &state,
            DEFAULT_WINDOW_ID,
            &ActionRequest {
                action: Action::ScrollIntoView,
                target_tree: TreeId::ROOT,
                target_node: tab_node_id(11),
                data: None,
            },
        );
        assert_eq!(scroll, A11yActionOutcome::ScrollIntoView(tab_node_id(11)));
    }
}
