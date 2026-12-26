//! Toolbar, sidebar, and tab-close control tree builders for `build_chrome_control_tree`.

use crate::controls::{
    ControlLayer, ControlNode, ControlNodeAction, ControlRegistry, ControlSurface,
    opaque_control_id,
};
use crate::layout::toolbar_overflow_button_rect;
use crate::layout_toolbar::{chrome_toolbar_rects, tab_close_button_rect};
use crate::layout_types::{ChromeLayout, LayoutInput, PixelRect};

struct ButtonSpec {
    key: String,
    parent_id: Option<String>,
    name: String,
    command: &'static str,
    bounds: PixelRect,
    expanded: Option<bool>,
    actions: Vec<ControlNodeAction>,
    shortcut: Option<&'static str>,
}

fn push_button(reg: &mut ControlRegistry, input: &LayoutInput, spec: ButtonSpec) {
    if !spec.bounds.is_non_empty() {
        return;
    }
    reg.push(ControlNode {
        id: opaque_control_id(input.window_id, &spec.key),
        window_id: input.window_id,
        surface: ControlSurface::Chrome,
        layer: ControlLayer::Base,
        parent_id: spec.parent_id,
        sensitive: None,
        role: "button".to_owned(),
        name: spec.name,
        command: Some(spec.command.to_owned()),
        bounds: spec.bounds,
        visible: true,
        enabled: true,
        focused: false,
        selected: None,
        expanded: spec.expanded,
        value: None,
        actions: spec.actions,
        shortcut: spec.shortcut.map(str::to_owned),
        revision: input.revision,
    });
}

struct NavItem {
    key: &'static str,
    name: &'static str,
    command: &'static str,
    bounds: Option<PixelRect>,
    shortcut: Option<&'static str>,
}

struct ActionItem {
    key: &'static str,
    name: &'static str,
    command: &'static str,
    bounds: Option<PixelRect>,
    is_toggle: bool,
}

struct DockItem {
    key: &'static str,
    name: &'static str,
    bounds: Option<PixelRect>,
    shortcut: Option<&'static str>,
}

/// Emit all interactive toolbar and sidebar control nodes into `reg`.
pub(crate) fn push_toolbar_and_sidebar_nodes(
    reg: &mut ControlRegistry,
    layout: &ChromeLayout,
    input: &LayoutInput,
) {
    let rects = chrome_toolbar_rects(layout, input.show_home_button);
    let omnibox_parent = opaque_control_id(input.window_id, "omnibox");
    let activate_hover = [ControlNodeAction::Activate, ControlNodeAction::Hover];

    let nav_items = [
        NavItem {
            key: "nav.back",
            name: "Back",
            command: "nav.back",
            bounds: rects.back,
            shortcut: Some("Alt+Left"),
        },
        NavItem {
            key: "nav.forward",
            name: "Forward",
            command: "nav.forward",
            bounds: rects.forward,
            shortcut: Some("Alt+Right"),
        },
        NavItem {
            key: "nav.reload",
            name: "Reload",
            command: "nav.reload",
            bounds: rects.reload,
            shortcut: Some("Ctrl+R"),
        },
        NavItem {
            key: "nav.home",
            name: "Home",
            command: "tabs.navigate_home",
            bounds: rects.home,
            shortcut: Some("Alt+Home"),
        },
    ];
    for item in nav_items {
        if let Some(bounds) = item.bounds {
            push_button(
                reg,
                input,
                ButtonSpec {
                    key: item.key.to_owned(),
                    parent_id: Some(omnibox_parent.clone()),
                    name: item.name.to_owned(),
                    command: item.command,
                    bounds,
                    expanded: None,
                    actions: activate_hover.to_vec(),
                    shortcut: item.shortcut,
                },
            );
        }
    }

    push_toolbar_action_nodes(reg, layout, input, &rects, &omnibox_parent);
    push_sidebar_and_profile_nodes(reg, layout, input, &rects, &omnibox_parent);
}

fn push_toolbar_action_nodes(
    reg: &mut ControlRegistry,
    layout: &ChromeLayout,
    input: &LayoutInput,
    rects: &crate::layout_toolbar::ChromeToolbarRects,
    omnibox_parent: &str,
) {
    let activate_hover = [ControlNodeAction::Activate, ControlNodeAction::Hover];
    let toggle_activate = [ControlNodeAction::Toggle, ControlNodeAction::Activate];
    let action_items = [
        ActionItem {
            key: "site.identity",
            name: "Site Identity",
            command: "ui.site_identity.toggle",
            bounds: rects.site_identity,
            is_toggle: true,
        },
        ActionItem {
            key: "bookmark.star",
            name: "Bookmark This Page",
            command: "bookmarks.toggle",
            bounds: rects.bookmark_star,
            is_toggle: true,
        },
        ActionItem {
            key: "split.toggle",
            name: "Toggle Split Pane",
            command: "ui.split_pane.toggle",
            bounds: rects.split_pane,
            is_toggle: true,
        },
        ActionItem {
            key: "extensions.button",
            name: "Extensions",
            command: "app.open_internal",
            bounds: rects.extensions,
            is_toggle: false,
        },
        ActionItem {
            key: "menu.overflow",
            name: "Browser Menu",
            command: "ui.menu.toggle",
            bounds: rects
                .app_menu
                .or_else(|| toolbar_overflow_button_rect(layout, input.show_home_button)),
            is_toggle: true,
        },
    ];
    for item in action_items {
        if let Some(bounds) = item.bounds {
            push_button(
                reg,
                input,
                ButtonSpec {
                    key: item.key.to_owned(),
                    parent_id: Some(omnibox_parent.to_owned()),
                    name: item.name.to_owned(),
                    command: item.command,
                    bounds,
                    expanded: item.is_toggle.then_some(false),
                    actions: if item.is_toggle {
                        toggle_activate.to_vec()
                    } else {
                        activate_hover.to_vec()
                    },
                    shortcut: None,
                },
            );
        }
    }
}

fn push_sidebar_and_profile_nodes(
    reg: &mut ControlRegistry,
    layout: &ChromeLayout,
    input: &LayoutInput,
    rects: &crate::layout_toolbar::ChromeToolbarRects,
    omnibox_parent: &str,
) {
    let activate_hover = [ControlNodeAction::Activate, ControlNodeAction::Hover];
    let toggle_activate = [ControlNodeAction::Toggle, ControlNodeAction::Activate];

    if let Some(bounds) = rects.sidebar_toggle {
        let parent_id = layout.sidebar.is_none().then(|| omnibox_parent.to_owned());
        push_button(
            reg,
            input,
            ButtonSpec {
                key: "sidebar.toggle".to_owned(),
                parent_id,
                name: "Toggle Sidebar".to_owned(),
                command: "ui.sidebar.toggle_mode",
                bounds,
                expanded: Some(layout.sidebar.is_some()),
                actions: toggle_activate.to_vec(),
                shortcut: Some("Ctrl+Shift+S"),
            },
        );
    }

    if let Some(bounds) = rects.space_switcher {
        push_button(
            reg,
            input,
            ButtonSpec {
                key: "space.switcher".to_owned(),
                parent_id: None,
                name: "Switch Space".to_owned(),
                command: "ui.space_switcher.toggle",
                bounds,
                expanded: Some(false),
                actions: toggle_activate.to_vec(),
                shortcut: None,
            },
        );
    }

    push_button(
        reg,
        input,
        ButtonSpec {
            key: "new_tab_button".to_owned(),
            parent_id: None,
            name: "New Tab".to_owned(),
            command: "tabs.create",
            bounds: layout.new_tab_button,
            expanded: None,
            actions: activate_hover.to_vec(),
            shortcut: Some("Ctrl+T"),
        },
    );

    push_sidebar_dock_and_profile_nodes(reg, layout, input, rects, omnibox_parent);
}

fn push_sidebar_dock_and_profile_nodes(
    reg: &mut ControlRegistry,
    layout: &ChromeLayout,
    input: &LayoutInput,
    rects: &crate::layout_toolbar::ChromeToolbarRects,
    omnibox_parent: &str,
) {
    let activate_hover = [ControlNodeAction::Activate, ControlNodeAction::Hover];
    let toggle_activate = [ControlNodeAction::Toggle, ControlNodeAction::Activate];
    let dock_items = [
        DockItem {
            key: "dock.overview",
            name: "Overview",
            bounds: rects.dock_overview,
            shortcut: None,
        },
        DockItem {
            key: "dock.bookmarks",
            name: "Bookmarks",
            bounds: rects.dock_bookmarks,
            shortcut: None,
        },
        DockItem {
            key: "dock.downloads",
            name: "Downloads",
            bounds: rects.dock_downloads,
            shortcut: None,
        },
        DockItem {
            key: "dock.settings",
            name: "Settings",
            bounds: rects.dock_settings,
            shortcut: Some("Ctrl+,"),
        },
    ];
    for item in dock_items {
        if let Some(bounds) = item.bounds {
            push_button(
                reg,
                input,
                ButtonSpec {
                    key: item.key.to_owned(),
                    parent_id: None,
                    name: item.name.to_owned(),
                    command: "app.open_internal",
                    bounds,
                    expanded: None,
                    actions: activate_hover.to_vec(),
                    shortcut: item.shortcut,
                },
            );
        }
    }

    let profile_parent = layout.sidebar.is_none().then(|| omnibox_parent.to_owned());
    push_button(
        reg,
        input,
        ButtonSpec {
            key: "profile_button".to_owned(),
            parent_id: profile_parent,
            name: format!("Profile: {}", input.active_profile_name),
            command: "ui.profile_switcher.toggle",
            bounds: layout.profile_button,
            expanded: Some(input.profile_switcher_open),
            actions: toggle_activate.to_vec(),
            shortcut: Some("Ctrl+Shift+P"),
        },
    );
}

/// Emit tab pill nodes and per-tab close (`tabs.close.<tab_id>`) child buttons.
pub(crate) fn push_tab_and_close_nodes(
    reg: &mut ControlRegistry,
    layout: &ChromeLayout,
    input: &LayoutInput,
) {
    for (idx, (tab_id, rect)) in layout.tab_rects.iter().enumerate() {
        if !rect.is_non_empty() {
            continue;
        }
        let tab = input.tabs.iter().find(|t| t.tab_id == *tab_id);
        let name = tab.map_or_else(|| format!("Tab {tab_id}"), |t| t.title.clone());
        let selected = tab.is_some_and(|t| t.active);
        let shortcut = (idx < 9).then(|| format!("Ctrl+{}", idx + 1));
        let tab_node_id = opaque_control_id(input.window_id, &format!("tab:{tab_id}"));

        if let Some(close_rect) = tab_close_button_rect(*rect) {
            push_button(
                reg,
                input,
                ButtonSpec {
                    key: format!("tabs.close.{tab_id}"),
                    parent_id: Some(tab_node_id.clone()),
                    name: format!("Close {name}"),
                    command: "tabs.close",
                    bounds: close_rect,
                    expanded: None,
                    actions: vec![ControlNodeAction::Activate, ControlNodeAction::Hover],
                    shortcut: selected.then_some("Ctrl+W"),
                },
            );
        }

        reg.push(ControlNode {
            id: tab_node_id,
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
