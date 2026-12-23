//! Unified window-independent control tree and hit-target mapping.

use serde::{Deserialize, Serialize};

use crate::commands::UiCommand;
use crate::layout::{ChromeHitTarget, ChromeLayout, LayoutInput, PixelRect};

/// Surface owning a [`ControlNode`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ControlSurface {
    /// Browser chrome UI (tabs, toolbar, sidebar, profile switcher, DevTools).
    Chrome,
    /// Rendered webpage content inside a tab pane.
    Web,
    /// Browser-owned internal application page (e.g., settings).
    App,
}

/// Supported interaction actions on a [`ControlNode`].
///
/// Named `ControlNodeAction` to avoid colliding with `axp_browser_proto::ControlAction`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ControlNodeAction {
    /// Primary activation (click / Enter / Space).
    Activate,
    /// Move keyboard focus to this control.
    Focus,
    /// Move pointer over this control.
    Hover,
    /// Secondary/context-menu click.
    SecondaryClick,
    /// Double-click activation.
    DoubleClick,
    /// Scroll inside this control.
    Scroll,
    /// Replace or edit the control's text value.
    SetValue,
    /// Pointer drag starting from this control.
    Drag,
    /// Toggle a boolean or popover state.
    Toggle,
    /// Dismiss an open overlay or banner.
    Dismiss,
}

/// Unified descriptor for a single discoverable, actionable UI control.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ControlNode {
    /// Deterministic opaque handle (`"opaque:<hex>"`).
    pub id: String,
    /// Owning window or popup identifier.
    pub window_id: u64,
    /// Owning surface (`chrome`, `web`, or `app`).
    pub surface: ControlSurface,
    /// Semantic role name (e.g., `"button"`, `"tab"`, `"textbox"`, `"menuitem"`).
    pub role: String,
    /// Accessible label exposed to agents and assistive technologies.
    pub name: String,
    /// Canonical [`UiCommand`] name executed when this control is activated.
    pub command: Option<String>,
    /// Real layout bounds in logical window pixels.
    pub bounds: PixelRect,
    /// Whether this control is currently visible.
    pub visible: bool,
    /// Whether this control is currently enabled for interaction.
    pub enabled: bool,
    /// Whether this control currently holds keyboard focus.
    pub focused: bool,
    /// Selection state for tabs and selectable items.
    pub selected: Option<bool>,
    /// Expanded/collapsed state for disclosure buttons and popover triggers.
    pub expanded: Option<bool>,
    /// Current editable or displayed value (e.g., omnibox URL text).
    pub value: Option<String>,
    /// Supported actions for this control.
    pub actions: Vec<ControlNodeAction>,
    /// Optional keyboard shortcut string (e.g., `"Ctrl+T"`).
    pub shortcut: Option<String>,
    /// Monotonic state revision when this control snapshot was produced.
    pub revision: u64,
}

/// Flat registry of [`ControlNode`]s produced from a [`ChromeLayout`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ControlRegistry {
    nodes: Vec<ControlNode>,
}

impl ControlRegistry {
    /// Create an empty [`ControlRegistry`].
    #[must_use]
    pub fn new() -> Self {
        Self { nodes: Vec::new() }
    }

    /// Insert a single [`ControlNode`] into the registry.
    pub fn push(&mut self, node: ControlNode) {
        self.nodes.push(node);
    }

    /// All registered control nodes in deterministic build order.
    #[must_use]
    pub fn nodes(&self) -> &[ControlNode] {
        &self.nodes
    }

    /// Find a control node by its opaque identifier.
    #[must_use]
    pub fn find_by_id(&self, id: &str) -> Option<&ControlNode> {
        self.nodes.iter().find(|n| n.id == id)
    }

    /// Return the topmost visible control whose bounds contain `(x, y)`.
    #[must_use]
    pub fn hit_test(&self, x: f32, y: f32) -> Option<&ControlNode> {
        self.nodes
            .iter()
            .find(|n| n.visible && n.bounds.contains(x, y))
    }

    /// Number of controls currently registered.
    #[must_use]
    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    /// Return `true` when the registry contains no controls.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }
}

/// Compute a deterministic opaque control identifier (`"opaque:<16-hex>"`) from a logical key.
#[must_use]
pub fn opaque_control_id(window_id: u64, key: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in window_id.to_le_bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash ^= u64::from(b':');
    hash = hash.wrapping_mul(0x0100_0000_01b3);
    for byte in key.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    format!("opaque:{hash:016x}")
}

/// Map a [`ChromeHitTarget`] variant to its canonical [`UiCommand`].
///
/// Returns `None` only for [`ChromeHitTarget::ChromeBackground`].
#[must_use]
pub fn command_for_hit(target: &ChromeHitTarget) -> Option<UiCommand> {
    match target {
        ChromeHitTarget::Tab(tab_id) => Some(UiCommand::TabsActivate { tab_id: *tab_id }),
        ChromeHitTarget::Omnibox => Some(UiCommand::OmniboxFocus),
        ChromeHitTarget::ThemeToggle => Some(UiCommand::UiThemeToggle),
        ChromeHitTarget::SettingsButton => Some(UiCommand::AppOpenInternal {
            page: "settings".to_owned(),
        }),
        ChromeHitTarget::Home => Some(UiCommand::TabsNavigateHome),
        ChromeHitTarget::NewTabButton => Some(UiCommand::TabsCreate),
        ChromeHitTarget::LayoutToggle => Some(UiCommand::UiSidebarToggleMode),
        ChromeHitTarget::ProfileButton => Some(UiCommand::UiProfileSwitcherToggle),
        ChromeHitTarget::ProfileSwitcherItem(profile_id) => Some(UiCommand::ProfilesSwitch {
            profile_id: profile_id.clone(),
        }),
        ChromeHitTarget::TakeoverBanner => Some(UiCommand::ControlTakeoverHuman),
        ChromeHitTarget::DevToolsTab(tab) => Some(UiCommand::DevToolsSelectTab { tab: *tab }),
        ChromeHitTarget::DevToolsBody => Some(UiCommand::DevToolsFocus),
        ChromeHitTarget::ContentPane { tab_id, .. } => {
            Some(UiCommand::PaneFocus { tab_id: *tab_id })
        }
        ChromeHitTarget::ChromeBackground => None,
    }
}

struct NodeSpec<'a> {
    key: String,
    role: &'static str,
    name: String,
    command: &'static str,
    bounds: PixelRect,
    focused: bool,
    selected: Option<bool>,
    expanded: Option<bool>,
    value: Option<String>,
    actions: Vec<ControlNodeAction>,
    shortcut: Option<&'a str>,
}

fn push_node(registry: &mut ControlRegistry, input: &LayoutInput, spec: NodeSpec<'_>) {
    if !spec.bounds.is_non_empty() {
        return;
    }
    registry.push(ControlNode {
        id: opaque_control_id(input.window_id, &spec.key),
        window_id: input.window_id,
        surface: ControlSurface::Chrome,
        role: spec.role.to_owned(),
        name: spec.name,
        command: Some(spec.command.to_owned()),
        bounds: spec.bounds,
        visible: true,
        enabled: true,
        focused: spec.focused,
        selected: spec.selected,
        expanded: spec.expanded,
        value: spec.value,
        actions: spec.actions,
        shortcut: spec.shortcut.map(str::to_owned),
        revision: input.revision,
    });
}

/// Build a [`ControlRegistry`] covering all 13 interactive [`ChromeHitTarget`] variants
/// in hit-test priority order. [`ChromeHitTarget::ChromeBackground`] is excluded.
#[must_use]
pub fn build_chrome_control_tree(layout: &ChromeLayout, input: &LayoutInput) -> ControlRegistry {
    let mut reg = ControlRegistry::new();
    push_overlay_nodes(&mut reg, layout, input);
    push_toolbar_nodes(&mut reg, layout, input);
    push_tab_nodes(&mut reg, layout, input);
    push_omnibox_and_banner_nodes(&mut reg, layout, input);
    push_devtools_and_pane_nodes(&mut reg, layout, input);
    reg
}

fn push_overlay_nodes(reg: &mut ControlRegistry, layout: &ChromeLayout, input: &LayoutInput) {
    for (profile_id, rect) in &layout.profile_switcher_rows {
        let name = input
            .profile_rows
            .iter()
            .find(|r| &r.id == profile_id)
            .map_or_else(|| profile_id.clone(), |r| r.name.clone());
        push_node(
            reg,
            input,
            NodeSpec {
                key: format!("profile_row:{profile_id}"),
                role: "menuitem",
                name,
                command: "profiles.switch",
                bounds: *rect,
                focused: false,
                selected: None,
                expanded: None,
                value: None,
                actions: vec![ControlNodeAction::Activate, ControlNodeAction::Hover],
                shortcut: None,
            },
        );
    }
}

fn push_toolbar_nodes(reg: &mut ControlRegistry, layout: &ChromeLayout, input: &LayoutInput) {
    let activate_hover = [ControlNodeAction::Activate, ControlNodeAction::Hover];
    let toggle_activate = [ControlNodeAction::Toggle, ControlNodeAction::Activate];
    let buttons = [
        (
            "new_tab_button",
            "New Tab".to_owned(),
            "tabs.create",
            layout.new_tab_button,
            None,
            None,
            activate_hover,
            Some("Ctrl+T"),
        ),
        (
            "theme_toggle",
            "Toggle Theme".to_owned(),
            "ui.theme.toggle",
            layout.theme_button,
            Some(input.theme_dark),
            None,
            toggle_activate,
            None,
        ),
        (
            "settings_button",
            "Settings".to_owned(),
            "app.open_internal",
            layout.settings_button,
            None,
            None,
            activate_hover,
            Some("Ctrl+,"),
        ),
        (
            "layout_toggle",
            "Toggle Tab Layout".to_owned(),
            "ui.sidebar.toggle_mode",
            layout.layout_toggle_button,
            None,
            None,
            toggle_activate,
            Some("Ctrl+Shift+B"),
        ),
        (
            "profile_button",
            format!("Profile: {}", input.active_profile_name),
            "ui.profile_switcher.toggle",
            layout.profile_button,
            None,
            Some(input.profile_switcher_open),
            toggle_activate,
            None,
        ),
    ];
    for (key, name, command, bounds, selected, expanded, actions, shortcut) in buttons {
        if key == "layout_toggle"
            && let Some(home_rect) = layout.home_button
        {
            push_node(
                reg,
                input,
                NodeSpec {
                    key: "home_button".to_owned(),
                    role: "button",
                    name: "Home".to_owned(),
                    command: "tabs.navigate_home",
                    bounds: home_rect,
                    focused: false,
                    selected: None,
                    expanded: None,
                    value: None,
                    actions: activate_hover.to_vec(),
                    shortcut: Some("Alt+Home"),
                },
            );
        }
        push_node(
            reg,
            input,
            NodeSpec {
                key: key.to_owned(),
                role: "button",
                name,
                command,
                bounds,
                focused: false,
                selected,
                expanded,
                value: None,
                actions: actions.to_vec(),
                shortcut,
            },
        );
    }
}

fn push_tab_nodes(reg: &mut ControlRegistry, layout: &ChromeLayout, input: &LayoutInput) {
    for (idx, (tab_id, rect)) in layout.tab_rects.iter().enumerate() {
        let tab = input.tabs.iter().find(|t| t.tab_id == *tab_id);
        let name = tab.map_or_else(|| format!("Tab {tab_id}"), |t| t.title.clone());
        let selected = tab.is_some_and(|t| t.active);
        let shortcut = (idx < 9).then(|| format!("Ctrl+{}", idx + 1));
        if !rect.is_non_empty() {
            continue;
        }
        reg.push(ControlNode {
            id: opaque_control_id(input.window_id, &format!("tab:{tab_id}")),
            window_id: input.window_id,
            surface: ControlSurface::Chrome,
            role: "tab".to_owned(),
            name,
            command: Some("tabs.activate".to_owned()),
            bounds: *rect,
            visible: true,
            enabled: true,
            focused: false,
            selected: Some(selected),
            expanded: None,
            value: None,
            actions: vec![
                ControlNodeAction::Activate,
                ControlNodeAction::Hover,
                ControlNodeAction::SecondaryClick,
                ControlNodeAction::Drag,
            ],
            shortcut,
            revision: input.revision,
        });
    }
}

fn push_omnibox_and_banner_nodes(
    reg: &mut ControlRegistry,
    layout: &ChromeLayout,
    input: &LayoutInput,
) {
    push_node(
        reg,
        input,
        NodeSpec {
            key: "omnibox".to_owned(),
            role: "textbox",
            name: "Address Bar".to_owned(),
            command: "omnibox.focus",
            bounds: layout.omnibox,
            focused: input.omnibox_focused,
            selected: None,
            expanded: None,
            value: Some(input.omnibox_text.clone()),
            actions: vec![
                ControlNodeAction::Focus,
                ControlNodeAction::SetValue,
                ControlNodeAction::Activate,
            ],
            shortcut: Some("Ctrl+L"),
        },
    );
    if let Some(banner_rect) = layout.takeover_banner {
        push_node(
            reg,
            input,
            NodeSpec {
                key: "takeover_banner".to_owned(),
                role: "status",
                name: "Take Over Control".to_owned(),
                command: "control.takeover_human",
                bounds: banner_rect,
                focused: false,
                selected: None,
                expanded: None,
                value: None,
                actions: vec![ControlNodeAction::Activate, ControlNodeAction::Dismiss],
                shortcut: None,
            },
        );
    }
}

fn push_devtools_and_pane_nodes(
    reg: &mut ControlRegistry,
    layout: &ChromeLayout,
    input: &LayoutInput,
) {
    for (tab, rect) in &layout.devtools_tab_rects {
        push_node(
            reg,
            input,
            NodeSpec {
                key: format!("devtools_tab:{}", tab.label()),
                role: "tab",
                name: tab.label().to_owned(),
                command: "devtools.select_tab",
                bounds: *rect,
                focused: false,
                selected: Some(*tab == input.devtools_active_tab),
                expanded: None,
                value: None,
                actions: vec![ControlNodeAction::Activate, ControlNodeAction::Hover],
                shortcut: None,
            },
        );
    }
    if let Some(dock_rect) = layout.devtools_dock {
        push_node(
            reg,
            input,
            NodeSpec {
                key: "devtools_body".to_owned(),
                role: "region",
                name: "DevTools".to_owned(),
                command: "devtools.focus",
                bounds: dock_rect,
                focused: false,
                selected: None,
                expanded: None,
                value: None,
                actions: vec![ControlNodeAction::Focus, ControlNodeAction::Scroll],
                shortcut: Some("F12"),
            },
        );
    }
    for (tab_id, pane_rect) in &layout.panes {
        let name = input
            .tabs
            .iter()
            .find(|t| t.tab_id == *tab_id)
            .map_or_else(|| format!("Tab {tab_id}"), |t| t.title.clone());
        push_node(
            reg,
            input,
            NodeSpec {
                key: format!("content_pane:{tab_id}"),
                role: "document",
                name,
                command: "pane.focus",
                bounds: *pane_rect,
                focused: false,
                selected: None,
                expanded: None,
                value: None,
                actions: vec![
                    ControlNodeAction::Focus,
                    ControlNodeAction::Activate,
                    ControlNodeAction::Scroll,
                ],
                shortcut: None,
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::{
        DevToolsTab, SidebarMode, TabLayoutItem, compute_chrome_layout, hit_test_chrome,
    };
    use crate::layout_types::ProfileRowInput;

    fn full_input(mode: SidebarMode) -> LayoutInput {
        LayoutInput {
            window_id: 42,
            sidebar_mode: mode,
            tabs: vec![
                TabLayoutItem {
                    tab_id: 10,
                    title: "Alpha".to_owned(),
                    url: "https://alpha.example".to_owned(),
                    active: true,
                    agent_active: true,
                },
                TabLayoutItem {
                    tab_id: 11,
                    title: "Beta".to_owned(),
                    url: "https://beta.example".to_owned(),
                    active: false,
                    agent_active: false,
                },
            ],
            show_home_button: true,
            omnibox_text: "https://alpha.example".to_owned(),
            omnibox_focused: false,
            active_profile_name: "Personal".to_owned(),
            profile_switcher_open: true,
            profile_rows: vec![
                ProfileRowInput {
                    id: "personal".to_owned(),
                    name: "Personal".to_owned(),
                },
                ProfileRowInput {
                    id: "work".to_owned(),
                    name: "Work".to_owned(),
                },
            ],
            devtools_open: true,
            devtools_active_tab: DevToolsTab::Console,
            theme_dark: true,
            revision: 3,
            ..LayoutInput::default()
        }
    }

    #[test]
    fn all_14_chrome_hit_targets_mapped() {
        for mode in [
            SidebarMode::VerticalExpanded,
            SidebarMode::VerticalCompact,
            SidebarMode::TopTabStrip,
        ] {
            let input = full_input(mode);
            let layout = compute_chrome_layout(&input, 1280, 800);
            let reg = build_chrome_control_tree(&layout, &input);

            assert!(!reg.is_empty());
            for node in reg.nodes() {
                assert!(!node.id.is_empty());
                assert!(node.id.starts_with("opaque:"));
                assert_eq!(node.window_id, 42);
                assert!(node.bounds.is_non_empty());
                assert!(!node.role.is_empty());
                assert!(!node.name.is_empty());
                assert!(node.command.is_some());
                assert_eq!(node.revision, 3);
            }

            let all_targets = [
                ChromeHitTarget::Tab(10),
                ChromeHitTarget::Omnibox,
                ChromeHitTarget::ThemeToggle,
                ChromeHitTarget::SettingsButton,
                ChromeHitTarget::Home,
                ChromeHitTarget::NewTabButton,
                ChromeHitTarget::LayoutToggle,
                ChromeHitTarget::ProfileButton,
                ChromeHitTarget::ProfileSwitcherItem("work".to_owned()),
                ChromeHitTarget::TakeoverBanner,
                ChromeHitTarget::DevToolsTab(DevToolsTab::Console),
                ChromeHitTarget::DevToolsBody,
                ChromeHitTarget::ContentPane {
                    tab_id: 10,
                    local_x: 1.0,
                    local_y: 1.0,
                },
            ];
            for target in &all_targets {
                let cmd = command_for_hit(target).expect("interactive target maps to command");
                let has_cmd = reg
                    .nodes()
                    .iter()
                    .any(|n| n.command.as_deref() == Some(cmd.canonical_name()));
                if mode == SidebarMode::VerticalCompact
                    && matches!(target, ChromeHitTarget::NewTabButton)
                {
                    continue;
                }
                assert!(has_cmd, "missing control for {target:?} in {mode:?}");
            }

            assert!(command_for_hit(&ChromeHitTarget::ChromeBackground).is_none());

            // Spot-check hit_test_chrome round-trip on non-overlapping control centers.
            let profile_btn = reg
                .nodes()
                .iter()
                .find(|n| n.command.as_deref() == Some("ui.profile_switcher.toggle"))
                .expect("profile button present");
            let (px, py) = profile_btn.bounds.center();
            assert_eq!(
                hit_test_chrome(&layout, px, py),
                ChromeHitTarget::ProfileButton
            );
        }
    }
}
