//! Exhaustive popover, modal dialog, and toolbar/sidebar control click dispatch.

use crate::model::ShellState;
use crate::shell::layout::{PixelRect, ShellLayout};

use super::rects::{ModalDialogHit, ShellControlHit, hit_test_modal_dialog, hit_test_popover};

/// Typed action dispatched from a popover menu row or modal dialog confirmation.
///
/// Replaces stringly-typed target matching with exhaustive compile-time dispatch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PopoverAction {
    /// Open a new tab via authoritative host command.
    NewTab,
    /// Open or focus the Home / Tab Overview surface.
    OpenHome,
    /// Navigate back in active tab history.
    Back,
    /// Navigate forward in active tab history.
    Forward,
    /// Reload the active tab.
    Reload,
    /// Duplicate the active tab URL in a new tab.
    DuplicateTab,
    /// Close the active tab.
    CloseTab,
    /// Toggle pinned state on the active tab.
    TogglePinTab,
    /// Toggle audio mute on the active tab.
    ToggleMuteTab,
    /// Toggle split-pane view on the active workspace.
    ToggleSplitPane,
    /// Toggle sidebar expanded/compact layout.
    ToggleSidebar,
    /// Open the find-in-page bar.
    OpenFindBar,
    /// Open DevTools on a specific tab.
    OpenDevTools(crate::devtools::DevToolsTab),
    /// Switch to local profile by 0-based index.
    SwitchProfile(usize),
    /// Switch to workspace/space by 0-based index.
    SwitchSpace(usize),
    /// Move active tab to workspace/space by 0-based index.
    MoveTabToSpace(usize),
    /// Select default search engine.
    SelectSearchEngine(axp_browser_proto::SearchEngine),
    /// Open an internal settings or library route (`browsr://<route>`).
    OpenInternalRoute(&'static str),
    /// Increase page zoom by 10%.
    ZoomIn,
    /// Decrease page zoom by 10%.
    ZoomOut,
    /// Reset page zoom to 100%.
    ZoomReset,
    /// Copy active tab URL (stripped of credentials).
    CopyCurrentUrl,
    /// Allow the pending permission prompt.
    PermissionAllow,
    /// Deny the pending permission prompt.
    PermissionDeny,
    /// Dismiss the active surface without side effects.
    Dismiss,
    /// Pause the active agent session.
    AgentPause,
    /// Transfer control from agent to human operator.
    AgentTakeover,
    /// Disconnect the active agent session.
    AgentDisconnect,
    /// Toggle bookmarks bar visibility.
    ToggleBookmarksBar,
    /// Toggle fullscreen presentation.
    ToggleFullscreen,
    /// Open a private/guest/temporary browsing tab.
    OpenPrivateTab,
    /// Trigger an explicit browser utility action.
    TriggerUtility(&'static str),
}

impl PopoverAction {
    /// Parse a declarative `map.js` popover or dialog target identifier into a typed [`PopoverAction`].
    #[must_use]
    pub fn parse(target: &str) -> Option<Self> {
        use crate::devtools::DevToolsTab;
        use axp_browser_proto::SearchEngine;
        match target {
            "new" => Some(Self::NewTab),
            "home" | "overview" => Some(Self::OpenHome),
            "back" => Some(Self::Back),
            "forward" => Some(Self::Forward),
            "reload" => Some(Self::Reload),
            "duplicate" => Some(Self::DuplicateTab),
            "close-tab" => Some(Self::CloseTab),
            "pin" => Some(Self::TogglePinTab),
            "mute" => Some(Self::ToggleMuteTab),
            "split" => Some(Self::ToggleSplitPane),
            "toggle-side" => Some(Self::ToggleSidebar),
            "find" => Some(Self::OpenFindBar),
            "elements" => Some(Self::OpenDevTools(DevToolsTab::Dom)),
            "network" | "timing" => Some(Self::OpenDevTools(DevToolsTab::Network)),
            "sources" => Some(Self::OpenDevTools(DevToolsTab::Sources)),
            "profile0" => Some(Self::SwitchProfile(0)),
            "profile1" => Some(Self::SwitchProfile(1)),
            "profile2" => Some(Self::SwitchProfile(2)),
            "space0" => Some(Self::SwitchSpace(0)),
            "space1" => Some(Self::SwitchSpace(1)),
            "space2" => Some(Self::SwitchSpace(2)),
            "space3" => Some(Self::SwitchSpace(3)),
            "move0" => Some(Self::MoveTabToSpace(0)),
            "move1" => Some(Self::MoveTabToSpace(1)),
            "move2" => Some(Self::MoveTabToSpace(2)),
            "move3" => Some(Self::MoveTabToSpace(3)),
            "use0" => Some(Self::SelectSearchEngine(SearchEngine::DuckDuckGo)),
            "use1" => Some(Self::SelectSearchEngine(SearchEngine::Google)),
            "use2" => Some(Self::SelectSearchEngine(SearchEngine::Brave)),
            "larger" => Some(Self::ZoomIn),
            "smaller" => Some(Self::ZoomOut),
            "resetzoom" => Some(Self::ZoomReset),
            "copy" => Some(Self::CopyCurrentUrl),
            "allow" => Some(Self::PermissionAllow),
            "deny" => Some(Self::PermissionDeny),
            "dismiss" | "done" => Some(Self::Dismiss),
            "paused" => Some(Self::AgentPause),
            "takeover" => Some(Self::AgentTakeover),
            "disconnect" => Some(Self::AgentDisconnect),
            "bookbar" => Some(Self::ToggleBookmarksBar),
            "fullscreen" => Some(Self::ToggleFullscreen),
            "private" | "guest" | "temporary" => Some(Self::OpenPrivateTab),
            other => Self::parse_route_or_utility(other),
        }
    }

    fn parse_route_or_utility(target: &str) -> Option<Self> {
        const ROUTES: &[(&str, &str)] = &[
            ("general", "general"),
            ("permissions", "permissions"),
            ("passwords", "passwords"),
            ("languages", "languages"),
            ("engines", "engines"),
            ("shortcuts", "shortcuts"),
            ("appearance", "appearance"),
            ("audit", "audit"),
            ("storage-settings", "storage-settings"),
            ("performance-settings", "performance-settings"),
            ("about", "about"),
            ("profiles", "profiles"),
            ("createLocal", "profiles"),
            ("renameLocal", "profiles"),
            ("spaces", "spaces"),
            ("newSpace", "spaces"),
            ("renameSpace", "spaces"),
            ("routes", "routes"),
            ("bookmarks", "bookmarks"),
            ("history", "history"),
            ("downloads", "downloads"),
            ("download-error", "downloads"),
            ("extensions", "extensions"),
            ("tasks", "tasks"),
            ("sessions-axp", "sessions-axp"),
            ("activity-log", "activity-log"),
            ("addresses", "addresses"),
            ("sessions", "sessions"),
            ("groups", "groups"),
            ("crash", "crashes"),
        ];
        if let Some(&(_, route)) = ROUTES.iter().find(|&&(k, _)| k == target) {
            return Some(Self::OpenInternalRoute(route));
        }
        const UTILITIES: &[&str] = &[
            "article",
            "notes",
            "media",
            "pip",
            "peek",
            "suggest",
            "translated",
            "capture",
            "har",
        ];
        UTILITIES
            .iter()
            .copied()
            .find(|&u| u == target)
            .map(Self::TriggerUtility)
    }
}

/// Outcome of handling a left-click on a toolbar/sidebar control, popover, or modal dialog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ChromeControlOutcome {
    None,
    Redraw,
    Command(axp_browser_proto::ShellControlCommand),
}

fn open_pop(state: &mut ShellState, id: &'static str) -> ChromeControlOutcome {
    state.popovers.open(id);
    ChromeControlOutcome::Redraw
}

fn settings_cmd(key: &str, value: &str) -> ChromeControlOutcome {
    ChromeControlOutcome::Command(axp_browser_proto::ShellControlCommand::SettingsUpdate {
        key: key.to_owned(),
        value: value.to_owned(),
    })
}

fn agent_cmd(action: &str) -> ChromeControlOutcome {
    ChromeControlOutcome::Command(axp_browser_proto::ShellControlCommand::AgentControl {
        action: action.to_owned(),
    })
}

fn toggle_split_pane_outcome(_state: &mut ShellState) -> ChromeControlOutcome {
    ChromeControlOutcome::Command(axp_browser_proto::ShellControlCommand::ToggleSplitPane {
        window_id: 1,
    })
}

/// Dispatch a left-click on a painted toolbar or sidebar [`ShellControlHit`].
pub(crate) fn apply_chrome_control_click(
    state: &mut ShellState,
    hit: ShellControlHit,
) -> ChromeControlOutcome {
    use axp_browser_proto::ShellControlCommand as Cmd;
    let tab_id = state.active_workspace().and_then(|w| w.active_tab_id);
    match hit {
        ShellControlHit::Back => tab_id.map_or(ChromeControlOutcome::None, |tab_id| {
            ChromeControlOutcome::Command(Cmd::Back { tab_id })
        }),
        ShellControlHit::Forward => tab_id.map_or(ChromeControlOutcome::None, |tab_id| {
            ChromeControlOutcome::Command(Cmd::Forward { tab_id })
        }),
        ShellControlHit::Reload => tab_id.map_or(ChromeControlOutcome::None, |tab_id| {
            ChromeControlOutcome::Command(Cmd::Reload { tab_id })
        }),
        ShellControlHit::SiteIdentity => open_pop(state, "identity"),
        ShellControlHit::BookmarkStar | ShellControlHit::SidebarBookmarks => {
            open_pop(state, "bookmark-menu")
        }
        ShellControlHit::SplitPaneToggle => toggle_split_pane_outcome(state),
        ShellControlHit::Extensions => open_pop(state, "extensions-pop"),
        ShellControlHit::AppMenu => open_pop(state, "menu"),
        ShellControlHit::SidebarToggle => {
            state.sidebar_mode = match state.sidebar_mode {
                axp_browser_ui::SidebarMode::VerticalExpanded => {
                    axp_browser_ui::SidebarMode::VerticalCompact
                }
                _ => axp_browser_ui::SidebarMode::VerticalExpanded,
            };
            ChromeControlOutcome::Redraw
        }
        ShellControlHit::SpaceSwitcher => open_pop(state, "space"),
        ShellControlHit::SidebarOverview => {
            state.open_home();
            ChromeControlOutcome::Redraw
        }
        ShellControlHit::SidebarDownloads => open_pop(state, "downloads-pop"),
        ShellControlHit::SidebarSettings => {
            crate::internal_pages::open_or_focus_settings(state);
            ChromeControlOutcome::Redraw
        }
    }
}

/// Dispatch a left-click against the currently open popover menu stack.
pub(crate) fn apply_popover_left_click(
    state: &mut ShellState,
    layout: &ShellLayout,
    x: f32,
    y: f32,
) -> ChromeControlOutcome {
    let Some(active_id) = state.popovers.active_id() else {
        return ChromeControlOutcome::None;
    };
    let Some(hit) = hit_test_popover(active_id, layout, x, y) else {
        state.popovers.dismiss_all();
        return ChromeControlOutcome::Redraw;
    };
    if hit.is_submenu || crate::popovers::menu_spec(hit.target).is_some() {
        state.popovers.open_submenu(hit.target);
        return ChromeControlOutcome::Redraw;
    }
    state.popovers.dismiss_all();
    if crate::dialog_specs::dialog_spec(hit.target).is_some() {
        let _ = state.modal_dialog.open(hit.target);
        return ChromeControlOutcome::Redraw;
    }
    PopoverAction::parse(hit.target).map_or(ChromeControlOutcome::Redraw, |action| {
        dispatch_popover_action(state, action)
    })
}

/// Exhaustively execute a typed [`PopoverAction`] with zero wildcard fallback.
pub(crate) fn dispatch_popover_action(
    state: &mut ShellState,
    action: PopoverAction,
) -> ChromeControlOutcome {
    use axp_browser_proto::ShellControlCommand as Cmd;
    let tab_id = state.active_workspace().and_then(|w| w.active_tab_id);
    match action {
        PopoverAction::NewTab => ChromeControlOutcome::Command(Cmd::CreateTab { url: None }),
        PopoverAction::OpenHome => {
            state.open_home();
            ChromeControlOutcome::Redraw
        }
        PopoverAction::Back => tab_id.map_or(ChromeControlOutcome::Redraw, |tab_id| {
            ChromeControlOutcome::Command(Cmd::Back { tab_id })
        }),
        PopoverAction::Forward => tab_id.map_or(ChromeControlOutcome::Redraw, |tab_id| {
            ChromeControlOutcome::Command(Cmd::Forward { tab_id })
        }),
        PopoverAction::Reload => tab_id.map_or(ChromeControlOutcome::Redraw, |tab_id| {
            ChromeControlOutcome::Command(Cmd::Reload { tab_id })
        }),
        PopoverAction::DuplicateTab => ChromeControlOutcome::Command(Cmd::CreateTab {
            url: state.active_tab().map(|t| t.url.clone()),
        }),
        PopoverAction::CloseTab => tab_id.map_or(ChromeControlOutcome::Redraw, |tab_id| {
            ChromeControlOutcome::Command(Cmd::CloseTab { tab_id })
        }),
        PopoverAction::TogglePinTab => {
            state.toggle_pin_active_tab();
            ChromeControlOutcome::Redraw
        }
        PopoverAction::ToggleMuteTab => settings_cmd("tab.mute", "toggle"),
        PopoverAction::ToggleSplitPane => toggle_split_pane_outcome(state),
        PopoverAction::ToggleSidebar => {
            apply_chrome_control_click(state, ShellControlHit::SidebarToggle)
        }
        PopoverAction::OpenFindBar => {
            state.find_bar.open = true;
            ChromeControlOutcome::Redraw
        }
        PopoverAction::OpenDevTools(dt_tab) => {
            state.devtools.open = true;
            state.devtools.set_active_tab(dt_tab);
            ChromeControlOutcome::Command(Cmd::SetDevToolsOpen { open: true })
        }
        PopoverAction::SwitchProfile(idx) => {
            let _ = state.switch_profile_index(idx);
            ChromeControlOutcome::Redraw
        }
        other => dispatch_popover_secondary(state, other),
    }
}

fn dispatch_popover_secondary(
    state: &mut ShellState,
    action: PopoverAction,
) -> ChromeControlOutcome {
    use axp_browser_proto::ShellControlCommand as Cmd;
    match action {
        PopoverAction::SwitchSpace(idx) | PopoverAction::MoveTabToSpace(idx) => {
            let target_ws = state
                .active_profile()
                .and_then(|p| p.workspaces.get(idx))
                .map(|ws| (ws.id.clone(), ws.active_tab_id));
            target_ws.map_or(ChromeControlOutcome::Redraw, |(workspace_id, tab_id)| {
                ChromeControlOutcome::Command(Cmd::SwitchWorkspace {
                    profile_id: state.active_profile_id.clone(),
                    workspace_id,
                    tab_id,
                })
            })
        }
        PopoverAction::SelectSearchEngine(engine) => {
            settings_cmd("search_engine", &format!("{engine:?}"))
        }
        PopoverAction::OpenInternalRoute(route) => {
            if route == "general" {
                crate::internal_pages::open_or_focus_settings(state);
            } else {
                state.open_tab(route, &format!("browsr://{route}"));
            }
            ChromeControlOutcome::Redraw
        }
        PopoverAction::ZoomIn => state
            .active_workspace()
            .and_then(|w| w.active_tab_id)
            .map_or(ChromeControlOutcome::Redraw, |tab_id| {
                ChromeControlOutcome::Command(Cmd::SetZoom {
                    tab_id,
                    delta_milli: 100,
                })
            }),
        PopoverAction::ZoomOut => state
            .active_workspace()
            .and_then(|w| w.active_tab_id)
            .map_or(ChromeControlOutcome::Redraw, |tab_id| {
                ChromeControlOutcome::Command(Cmd::SetZoom {
                    tab_id,
                    delta_milli: -100,
                })
            }),
        PopoverAction::ZoomReset => settings_cmd("default_zoom_percent", "100"),
        PopoverAction::CopyCurrentUrl => {
            if let Some(tab) = state.active_tab() {
                state.last_copied_url = Some(crate::text_input::strip_url_credentials(&tab.url));
            }
            ChromeControlOutcome::Redraw
        }
        PopoverAction::PermissionAllow | PopoverAction::PermissionDeny => {
            let allow = matches!(action, PopoverAction::PermissionAllow);
            state
                .active_workspace()
                .and_then(|w| w.active_tab_id)
                .and_then(|tid| state.permissions.active_for_tab(tid))
                .cloned()
                .map_or(ChromeControlOutcome::Redraw, |prompt| {
                    ChromeControlOutcome::Command(Cmd::ApprovePermission {
                        request_id: prompt.request_id,
                        kind: prompt.kind,
                        allow,
                        persist: false,
                    })
                })
        }
        PopoverAction::Dismiss => ChromeControlOutcome::Redraw,
        PopoverAction::AgentPause => agent_cmd("pause"),
        PopoverAction::AgentTakeover => agent_cmd("takeover"),
        PopoverAction::AgentDisconnect => agent_cmd("disconnect"),
        PopoverAction::ToggleBookmarksBar => settings_cmd("bookmarks_bar", "toggle"),
        PopoverAction::ToggleFullscreen => settings_cmd("window.fullscreen", "toggle"),
        PopoverAction::OpenPrivateTab => ChromeControlOutcome::Command(Cmd::CreateTab {
            url: Some("about:blank".to_owned()),
        }),
        PopoverAction::TriggerUtility(kind) => settings_cmd(&format!("utility.{kind}"), "trigger"),
        PopoverAction::NewTab
        | PopoverAction::OpenHome
        | PopoverAction::Back
        | PopoverAction::Forward
        | PopoverAction::Reload
        | PopoverAction::DuplicateTab
        | PopoverAction::CloseTab
        | PopoverAction::TogglePinTab
        | PopoverAction::ToggleMuteTab
        | PopoverAction::ToggleSplitPane
        | PopoverAction::ToggleSidebar
        | PopoverAction::OpenFindBar
        | PopoverAction::OpenDevTools(_)
        | PopoverAction::SwitchProfile(_) => ChromeControlOutcome::Redraw,
    }
}

/// Dispatch a left-click against the active modal dialog's Cancel/Confirm buttons.
pub(crate) fn apply_modal_dialog_left_click(
    state: &mut ShellState,
    viewport: PixelRect,
    x: f32,
    y: f32,
) -> ChromeControlOutcome {
    let Some(hit) = hit_test_modal_dialog(state, viewport, x, y) else {
        return ChromeControlOutcome::None;
    };
    match hit {
        ModalDialogHit::Cancel => {
            let _ = state.modal_dialog.handle_escape();
            ChromeControlOutcome::Redraw
        }
        ModalDialogHit::Primary => {
            let target_route = state
                .modal_dialog
                .active_id()
                .and_then(crate::dialog_specs::dialog_spec)
                .map(|s| s.target_route);
            state.modal_dialog.close();
            target_route
                .and_then(PopoverAction::parse)
                .map_or(ChromeControlOutcome::Redraw, |action| {
                    dispatch_popover_action(state, action)
                })
        }
        ModalDialogHit::Outside => ChromeControlOutcome::None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_pane_toggle_emits_authoritative_command() {
        let mut state = ShellState::new("default", Some("https://example.com"));
        state.apply_host_tab_sync(
            &[(1, "Example".to_owned(), "https://example.com".to_owned())],
            Some(1),
        );
        let outcome = apply_chrome_control_click(&mut state, ShellControlHit::SplitPaneToggle);
        assert_eq!(
            outcome,
            ChromeControlOutcome::Command(
                axp_browser_proto::ShellControlCommand::ToggleSplitPane { window_id: 1 }
            )
        );
    }

    #[test]
    fn popover_action_parses_all_declared_non_submenu_non_dialog_rows() {
        for &menu_id in crate::popovers::POPOVER_MENU_IDS {
            let spec = crate::popovers::menu_spec(menu_id).expect("menu spec");
            for row in spec.rows {
                if let crate::popovers::MenuRowKind::Action {
                    target, submenu, ..
                } = *row
                {
                    if submenu
                        || crate::popovers::menu_spec(target).is_some()
                        || crate::dialog_specs::dialog_spec(target).is_some()
                    {
                        continue;
                    }
                    assert!(
                        PopoverAction::parse(target).is_some(),
                        "unmapped popover target `{target}` in menu `{menu_id}`"
                    );
                }
            }
        }
    }
}
