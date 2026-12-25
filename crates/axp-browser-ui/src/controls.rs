//! Unified window-independent control tree and hit-target mapping.

use serde::{Deserialize, Serialize};

use crate::commands::UiCommand;
use crate::layout::{
    ChromeHitTarget, ChromeLayout, LayoutInput, PixelRect, omnibox_input_rect,
    toolbar_overflow_button_rect,
};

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

/// Z-layer separating base chrome controls from overlays and modal dialogs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ControlLayer {
    /// Persistent base chrome layout (tabs, omnibox, toolbar, content panes).
    #[default]
    Base,
    /// Transient or docked overlay surfaces (profile switcher rows, DevTools dock).
    Overlay,
    /// Modal dialog blocking interaction with lower layers.
    Modal,
}

/// Classification explaining why a UI control must be redacted in agent captures.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UiSensitiveReason {
    /// Password input field.
    PasswordInput,
    /// Password manager credential field.
    PasswordManagerField,
    /// Encrypted sync secret or passphrase field.
    SyncSecret,
    /// AI provider BYOK API key field.
    AiByokKey,
    /// Omnibox content that may carry auth tokens, query secrets, or credentials.
    SensitiveOmniboxToken,
    /// Explicit host policy rule flagging this region for redaction.
    HostPolicyRule,
}

/// Axis-aligned UI control rectangle marked for redaction in agent captures.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiSensitiveRect {
    /// Logical pixel bounds of the sensitive control.
    pub rect: PixelRect,
    /// Reason the control requires redaction.
    pub reason: UiSensitiveReason,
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
    /// Z-layer separating base controls from overlays and modals.
    pub layer: ControlLayer,
    /// Optional opaque identifier of the containing parent control.
    pub parent_id: Option<String>,
    /// Optional redaction reason when this control may expose sensitive data.
    pub sensitive: Option<UiSensitiveReason>,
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

    /// Return redaction rectangles for all visible, non-empty controls marked sensitive.
    #[must_use]
    pub fn sensitive_rects(&self) -> Vec<UiSensitiveRect> {
        self.nodes
            .iter()
            .filter_map(|n| {
                let reason = n.sensitive?;
                if n.visible && n.bounds.is_non_empty() {
                    Some(UiSensitiveRect {
                        rect: n.bounds,
                        reason,
                    })
                } else {
                    None
                }
            })
            .collect()
    }

    /// Return pairs of opaque IDs for visible, non-empty sibling controls
    /// (same `layer` and `parent_id`) whose bounds have positive intersection area.
    #[must_use]
    pub fn sibling_overlaps(&self) -> Vec<(String, String)> {
        let mut overlaps = Vec::new();
        for (i, a) in self.nodes.iter().enumerate() {
            if !a.visible || !a.bounds.is_non_empty() {
                continue;
            }
            for b in &self.nodes[i + 1..] {
                if !b.visible || !b.bounds.is_non_empty() {
                    continue;
                }
                if a.layer == b.layer
                    && a.parent_id == b.parent_id
                    && rects_have_positive_overlap(a.bounds, b.bounds)
                {
                    overlaps.push((a.id.clone(), b.id.clone()));
                }
            }
        }
        overlaps
    }
}

fn rects_have_positive_overlap(a: PixelRect, b: PixelRect) -> bool {
    let ax1 = a.x.saturating_add(a.width);
    let ay1 = a.y.saturating_add(a.height);
    let bx1 = b.x.saturating_add(b.width);
    let by1 = b.y.saturating_add(b.height);
    a.x.max(b.x) < ax1.min(bx1) && a.y.max(b.y) < ay1.min(by1)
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
    layer: ControlLayer,
    parent_id: Option<String>,
    sensitive: Option<UiSensitiveReason>,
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
        layer: spec.layer,
        parent_id: spec.parent_id,
        sensitive: spec.sensitive,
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
                layer: ControlLayer::Overlay,
                parent_id: None,
                sensitive: None,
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

struct ToolbarButtonSpec {
    key: &'static str,
    name: String,
    command: &'static str,
    bounds: PixelRect,
    selected: Option<bool>,
    expanded: Option<bool>,
    actions: [ControlNodeAction; 2],
    shortcut: Option<&'static str>,
}

fn push_toolbar_button(
    reg: &mut ControlRegistry,
    input: &LayoutInput,
    parent_id: Option<String>,
    spec: ToolbarButtonSpec,
) {
    push_node(
        reg,
        input,
        NodeSpec {
            key: spec.key.to_owned(),
            layer: ControlLayer::Base,
            parent_id,
            sensitive: None,
            role: "button",
            name: spec.name,
            command: spec.command,
            bounds: spec.bounds,
            focused: false,
            selected: spec.selected,
            expanded: spec.expanded,
            value: None,
            actions: spec.actions.to_vec(),
            shortcut: spec.shortcut,
        },
    );
}

fn toolbar_buttons(layout: &ChromeLayout, input: &LayoutInput) -> [ToolbarButtonSpec; 5] {
    let activate_hover = [ControlNodeAction::Activate, ControlNodeAction::Hover];
    let toggle_activate = [ControlNodeAction::Toggle, ControlNodeAction::Activate];
    [
        ToolbarButtonSpec {
            key: "new_tab_button",
            name: "New Tab".to_owned(),
            command: "tabs.create",
            bounds: layout.new_tab_button,
            selected: None,
            expanded: None,
            actions: activate_hover,
            shortcut: Some("Ctrl+T"),
        },
        ToolbarButtonSpec {
            key: "theme_toggle",
            name: "Toggle Theme".to_owned(),
            command: "ui.theme.toggle",
            bounds: layout.theme_button,
            selected: Some(input.theme_dark),
            expanded: None,
            actions: toggle_activate,
            shortcut: None,
        },
        ToolbarButtonSpec {
            key: "settings_button",
            name: "Settings".to_owned(),
            command: "app.open_internal",
            bounds: layout.settings_button,
            selected: None,
            expanded: None,
            actions: activate_hover,
            shortcut: Some("Ctrl+,"),
        },
        ToolbarButtonSpec {
            key: "layout_toggle",
            name: "Toggle Tab Layout".to_owned(),
            command: "ui.sidebar.toggle_mode",
            bounds: layout.layout_toggle_button,
            selected: None,
            expanded: None,
            actions: toggle_activate,
            shortcut: Some("Ctrl+Shift+S"),
        },
        ToolbarButtonSpec {
            key: "profile_button",
            name: format!("Profile: {}", input.active_profile_name),
            command: "ui.profile_switcher.toggle",
            bounds: layout.profile_button,
            selected: None,
            expanded: Some(input.profile_switcher_open),
            actions: toggle_activate,
            shortcut: Some("Ctrl+Shift+P"),
        },
    ]
}

fn push_toolbar_nodes(reg: &mut ControlRegistry, layout: &ChromeLayout, input: &LayoutInput) {
    let omnibox_parent = opaque_control_id(input.window_id, "omnibox");
    if let Some(overflow_rect) = toolbar_overflow_button_rect(layout, input.show_home_button) {
        push_toolbar_button(
            reg,
            input,
            Some(omnibox_parent.clone()),
            ToolbarButtonSpec {
                key: "toolbar_overflow_button",
                name: "More Toolbar Actions".to_owned(),
                command: "app.open_internal",
                bounds: overflow_rect,
                selected: None,
                expanded: Some(false),
                actions: [ControlNodeAction::Activate, ControlNodeAction::Hover],
                shortcut: None,
            },
        );
    }
    for spec in toolbar_buttons(layout, input) {
        if spec.key == "layout_toggle"
            && let Some(home_rect) = layout.home_button
        {
            push_toolbar_button(
                reg,
                input,
                Some(omnibox_parent.clone()),
                ToolbarButtonSpec {
                    key: "home_button",
                    name: "Home".to_owned(),
                    command: "tabs.navigate_home",
                    bounds: home_rect,
                    selected: None,
                    expanded: None,
                    actions: [ControlNodeAction::Activate, ControlNodeAction::Hover],
                    shortcut: Some("Alt+Home"),
                },
            );
        }
        let in_sidebar = spec.key == "new_tab_button"
            || (spec.key == "profile_button" && layout.sidebar.is_some());
        let parent_id = (!in_sidebar).then(|| omnibox_parent.clone());
        push_toolbar_button(reg, input, parent_id, spec);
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
            layer: ControlLayer::Base,
            parent_id: None,
            sensitive: None,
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
    let omnibox_bounds = omnibox_input_rect(layout, input.show_home_button);
    push_node(
        reg,
        input,
        NodeSpec {
            key: "omnibox".to_owned(),
            layer: ControlLayer::Base,
            parent_id: None,
            sensitive: Some(UiSensitiveReason::SensitiveOmniboxToken),
            role: "textbox",
            name: "Address Bar".to_owned(),
            command: "omnibox.focus",
            bounds: omnibox_bounds,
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
        let banner_id = opaque_control_id(input.window_id, "takeover_banner");
        let btn_w = 140u32.min(banner_rect.width);
        let btn_h = banner_rect
            .height
            .saturating_sub(8)
            .max(banner_rect.height.min(1));
        let btn_x = banner_rect
            .x
            .saturating_add(banner_rect.width)
            .saturating_sub(btn_w.saturating_add(8))
            .max(banner_rect.x);
        let btn_y = banner_rect
            .y
            .saturating_add(banner_rect.height.saturating_sub(btn_h) / 2);
        push_node(
            reg,
            input,
            NodeSpec {
                key: "takeover_button".to_owned(),
                layer: ControlLayer::Base,
                parent_id: Some(banner_id),
                sensitive: None,
                role: "button",
                name: "Take Over Control".to_owned(),
                command: "control.takeover_human",
                bounds: PixelRect {
                    x: btn_x,
                    y: btn_y,
                    width: btn_w,
                    height: btn_h,
                },
                focused: false,
                selected: None,
                expanded: None,
                value: None,
                actions: vec![ControlNodeAction::Activate],
                shortcut: None,
            },
        );
        push_node(
            reg,
            input,
            NodeSpec {
                key: "takeover_banner".to_owned(),
                layer: ControlLayer::Base,
                parent_id: None,
                sensitive: None,
                role: "status",
                name: "Agent is controlling this tab".to_owned(),
                command: "control.takeover_human",
                bounds: banner_rect,
                focused: false,
                selected: None,
                expanded: None,
                value: None,
                actions: vec![ControlNodeAction::Dismiss],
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
    let devtools_parent = opaque_control_id(input.window_id, "devtools_body");
    for (tab, rect) in &layout.devtools_tab_rects {
        push_node(
            reg,
            input,
            NodeSpec {
                key: format!("devtools_tab:{}", tab.label()),
                layer: ControlLayer::Base,
                parent_id: Some(devtools_parent.clone()),
                sensitive: None,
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
                layer: ControlLayer::Base,
                parent_id: None,
                sensitive: None,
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
                layer: ControlLayer::Base,
                parent_id: None,
                sensitive: None,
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
    use crate::layout::{DevToolsTab, SidebarMode, compute_chrome_layout, hit_test_chrome};
    use crate::layout_types::{ProfileRowInput, TabLayoutItem};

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

    fn tab_item(tab_id: u64, title: &str, url: &str, active: bool) -> TabLayoutItem {
        TabLayoutItem {
            tab_id,
            title: title.to_owned(),
            url: url.to_owned(),
            active,
            agent_active: false,
        }
    }

    fn layout_scenarios() -> [(&'static str, LayoutInput); 5] {
        [
            (
                "default",
                LayoutInput {
                    window_id: 7,
                    tabs: vec![tab_item(1, "Home", "https://home.example", true)],
                    ..LayoutInput::default()
                },
            ),
            (
                "sidebar_top",
                LayoutInput {
                    window_id: 7,
                    sidebar_mode: SidebarMode::TopTabStrip,
                    tabs: vec![
                        tab_item(1, "A", "https://a.example", true),
                        tab_item(2, "B", "https://b.example", false),
                    ],
                    ..LayoutInput::default()
                },
            ),
            (
                "split_pane",
                LayoutInput {
                    window_id: 7,
                    tabs: vec![
                        tab_item(1, "Left", "https://left.example", true),
                        tab_item(2, "Right", "https://right.example", false),
                    ],
                    split_panes: Some(vec![
                        (
                            1,
                            PixelRect {
                                x: 260,
                                y: 60,
                                width: 510,
                                height: 740,
                            },
                        ),
                        (
                            2,
                            PixelRect {
                                x: 770,
                                y: 60,
                                width: 510,
                                height: 740,
                            },
                        ),
                    ]),
                    ..LayoutInput::default()
                },
            ),
            (
                "profile_switcher",
                LayoutInput {
                    window_id: 7,
                    sidebar_mode: SidebarMode::VerticalCompact,
                    tabs: vec![tab_item(1, "Profile", "https://profile.example", true)],
                    profile_switcher_open: true,
                    profile_rows: vec![
                        ProfileRowInput {
                            id: "p1".to_owned(),
                            name: "Personal".to_owned(),
                        },
                        ProfileRowInput {
                            id: "p2".to_owned(),
                            name: "Work".to_owned(),
                        },
                    ],
                    ..LayoutInput::default()
                },
            ),
            ("devtools_open", full_input(SidebarMode::VerticalExpanded)),
        ]
    }

    #[test]
    fn sensitive_rects_and_no_sibling_overlaps_across_layouts() {
        for (label, input) in layout_scenarios() {
            let layout = compute_chrome_layout(&input, 1280, 800);
            let reg = build_chrome_control_tree(&layout, &input);
            let sensitive = reg.sensitive_rects();
            assert_eq!(
                sensitive.len(),
                1,
                "expected omnibox sensitive rect in {label}"
            );
            let expected_omnibox = omnibox_input_rect(&layout, input.show_home_button);
            assert_eq!(
                sensitive[0].rect, expected_omnibox,
                "omnibox rect mismatch in {label}"
            );
            for btn_key in [
                "home_button",
                "theme_toggle",
                "settings_button",
                "layout_toggle",
                "profile_button",
            ] {
                if let Some(btn) = reg.find_by_id(&opaque_control_id(input.window_id, btn_key)) {
                    assert!(
                        !rects_have_positive_overlap(expected_omnibox, btn.bounds),
                        "omnibox overlaps {btn_key} in {label}"
                    );
                }
            }
            assert_eq!(
                sensitive[0].reason,
                UiSensitiveReason::SensitiveOmniboxToken,
                "omnibox reason mismatch in {label}"
            );
            assert!(
                reg.sibling_overlaps().is_empty(),
                "unexpected sibling overlaps in {label}: {:?}",
                reg.sibling_overlaps()
            );
        }
    }

    #[test]
    fn narrow_viewport_exposes_toolbar_overflow_button_and_synced_shortcuts() {
        let mut input = full_input(SidebarMode::TopTabStrip);
        input.tabs[0].agent_active = true;
        let layout = compute_chrome_layout(&input, 340, 600);
        let reg = build_chrome_control_tree(&layout, &input);

        assert!(
            reg.find_by_id(&opaque_control_id(
                input.window_id,
                "toolbar_overflow_button"
            ))
            .is_some(),
            "expected toolbar_overflow_button on narrow viewport"
        );
        let layout_btn = reg
            .find_by_id(&opaque_control_id(input.window_id, "layout_toggle"))
            .expect("layout_toggle present");
        assert_eq!(layout_btn.shortcut.as_deref(), Some("Ctrl+Shift+S"));
        let profile_btn = reg
            .find_by_id(&opaque_control_id(input.window_id, "profile_button"))
            .expect("profile_button present");
        assert_eq!(profile_btn.shortcut.as_deref(), Some("Ctrl+Shift+P"));

        let banner = reg
            .find_by_id(&opaque_control_id(input.window_id, "takeover_banner"))
            .expect("takeover_banner present");
        assert_eq!(banner.role, "status");
        let takeover_btn = reg
            .find_by_id(&opaque_control_id(input.window_id, "takeover_button"))
            .expect("takeover_button present");
        assert_eq!(takeover_btn.role, "button");
        assert_eq!(takeover_btn.parent_id.as_deref(), Some(banner.id.as_str()));
    }
}
