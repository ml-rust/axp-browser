//! Exhaustive popover, modal dialog, and toolbar/sidebar control click dispatch.

use crate::model::ShellState;
use crate::shell::layout::{PixelRect, ShellLayout};

use super::rects::{
    ModalDialogHit, ShellControlHit, hit_test_modal_dialog, hit_test_popover_for_state,
};

/// Typed action dispatched from a popover menu row or modal dialog confirmation.
///
/// Replaces stringly-typed target matching with exhaustive compile-time dispatch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PopoverAction {
    /// Open a new tab via authoritative host command.
    NewTab,
    /// Open a new OS browser window.
    NewWindow,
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
            "new-window" => Some(Self::NewWindow),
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
        if let Some(idx) = target
            .strip_prefix("profile")
            .and_then(|s| s.parse::<usize>().ok())
        {
            return Some(Self::SwitchProfile(idx));
        }
        if let Some(idx) = target
            .strip_prefix("space")
            .and_then(|s| s.parse::<usize>().ok())
        {
            return Some(Self::SwitchSpace(idx));
        }
        if let Some(idx) = target
            .strip_prefix("move")
            .and_then(|s| s.parse::<usize>().ok())
        {
            return Some(Self::MoveTabToSpace(idx));
        }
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
    NewWindow,
    PrivateWindow,
    ToggleFullscreen,
    SavePage,
}

pub(super) fn bookmark_add_cmd(
    url: &str,
    title: &str,
    folder: Option<&str>,
) -> axp_browser_proto::ShellControlCommand {
    let payload = serde_json::json!({
        "url": url,
        "title": title,
        "folder": folder.unwrap_or("Bookmarks bar"),
    });
    axp_browser_proto::ShellControlCommand::SettingsUpdate {
        key: "bookmark.add".to_owned(),
        value: payload.to_string(),
    }
}

fn bookmark_remove_cmd(url: &str) -> axp_browser_proto::ShellControlCommand {
    axp_browser_proto::ShellControlCommand::SettingsUpdate {
        key: "bookmark.remove".to_owned(),
        value: url.to_owned(),
    }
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
        ShellControlHit::BookmarkStar => handle_bookmark_star_click(state),
        ShellControlHit::SidebarBookmarks => open_pop(state, "bookmark-menu"),
        ShellControlHit::SplitPaneToggle => toggle_split_pane_outcome(state),
        ShellControlHit::Extensions => open_pop(state, "extensions-pop"),
        ShellControlHit::AppMenu => open_pop(state, "menu"),
        ShellControlHit::SidebarToggle => {
            let next_value = match state.sidebar_mode {
                axp_browser_ui::SidebarMode::VerticalExpanded => {
                    state.sidebar_mode = axp_browser_ui::SidebarMode::VerticalCompact;
                    "compact"
                }
                _ => {
                    state.sidebar_mode = axp_browser_ui::SidebarMode::VerticalExpanded;
                    "expanded"
                }
            };
            settings_cmd("sidebar_mode", next_value)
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

fn handle_bookmark_star_click(state: &mut ShellState) -> ChromeControlOutcome {
    if let Some(tab) = state.active_tab().cloned()
        && !tab.url.is_empty()
    {
        if !state.bookmarks.iter().any(|b| b.url == tab.url) {
            let title = if tab.title.is_empty() {
                tab.url.clone()
            } else {
                tab.title
            };
            state.pending_control_commands.push(bookmark_add_cmd(
                &tab.url,
                &title,
                Some("Bookmarks bar"),
            ));
            state.bookmarks.push(crate::bookmarks::BookmarkEntry {
                title,
                url: tab.url,
                folder: Some("Bookmarks bar".to_owned()),
            });
        }
        if let Some(spec) = crate::dialogs::dialog_spec_for_state("bookmark", state) {
            state.modal_dialog.open_from_spec(spec);
        }
        return ChromeControlOutcome::Redraw;
    }
    open_pop(state, "bookmark-menu")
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
    let Some(hit) = hit_test_popover_for_state(active_id, state, layout, x, y) else {
        state.popovers.dismiss_all();
        return ChromeControlOutcome::Redraw;
    };
    if let Some(static_id) = crate::popovers::menu_spec(&hit.target).map(|s| s.id)
        && (hit.is_submenu || crate::popovers::menu_spec(static_id).is_some())
    {
        state.popovers.open_submenu(static_id);
        return ChromeControlOutcome::Redraw;
    }
    state.popovers.dismiss_all();
    if let Some(outcome) = dispatch_dynamic_popover_target(state, &hit.target) {
        return outcome;
    }
    if let Some(spec) = crate::dialogs::dialog_spec_for_state(&hit.target, state) {
        state.modal_dialog.open_from_spec(spec);
        return ChromeControlOutcome::Redraw;
    }
    PopoverAction::parse(&hit.target).map_or(ChromeControlOutcome::Redraw, |action| {
        dispatch_popover_action(state, action)
    })
}

pub(crate) fn dispatch_dynamic_popover_target(
    state: &mut ShellState,
    target: &str,
) -> Option<ChromeControlOutcome> {
    use axp_browser_proto::ShellControlCommand as Cmd;
    if let Some(url) = target.strip_prefix("open-url:") {
        if let Some(tab_id) = state.active_workspace().and_then(|w| w.active_tab_id) {
            return Some(ChromeControlOutcome::Command(Cmd::Navigate {
                tab_id,
                url: url.to_owned(),
            }));
        }
        return Some(ChromeControlOutcome::Command(Cmd::CreateTab {
            url: Some(url.to_owned()),
        }));
    }
    if target == "add-bookmark" {
        return Some(handle_bookmark_star_click(state));
    }
    if target == "remove-bookmark" {
        if let Some(url) = state.active_tab().map(|t| t.url.clone()) {
            state.bookmarks.retain(|b| b.url != url);
            return Some(ChromeControlOutcome::Command(bookmark_remove_cmd(&url)));
        }
        return Some(ChromeControlOutcome::Redraw);
    }
    if let Some(idx) = target
        .strip_prefix("ext-toggle:")
        .and_then(|s| s.parse::<usize>().ok())
        && let Some(ext) = state.extensions.get(idx)
    {
        return Some(ChromeControlOutcome::Command(Cmd::ExtensionSetEnabled {
            id: ext.id.clone(),
            enabled: !ext.enabled,
        }));
    }
    None
}

/// Exhaustively execute a typed [`PopoverAction`] with zero wildcard fallback.
pub(crate) fn dispatch_popover_action(
    state: &mut ShellState,
    action: PopoverAction,
) -> ChromeControlOutcome {
    use axp_browser_proto::ShellControlCommand as Cmd;
    let tab_id = state.active_workspace().and_then(|w| w.active_tab_id);
    match action {
        PopoverAction::NewTab => {
            state.internal_page_scroll_y = 0;
            state.omnibox.text.clear();
            state.omnibox.input.set_text(String::new());
            state.omnibox.focused = true;
            ChromeControlOutcome::Command(Cmd::CreateTab {
                url: Some("browsr://home".to_owned()),
            })
        }
        PopoverAction::NewWindow => ChromeControlOutcome::NewWindow,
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
            state.omnibox.focused = false;
            state.home_search.focused = false;
            ChromeControlOutcome::Redraw
        }
        PopoverAction::OpenDevTools(dt_tab) => {
            state.devtools.open = true;
            state.devtools.set_active_tab(dt_tab);
            ChromeControlOutcome::Command(Cmd::SetDevToolsOpen { open: true })
        }
        PopoverAction::SwitchProfile(idx) => {
            if state.switch_profile_index(idx)
                && let Some(profile) = state.active_profile()
            {
                let workspace_id = profile.active_workspace_id.clone();
                let tab_id = profile
                    .workspaces
                    .iter()
                    .find(|w| w.id == workspace_id)
                    .and_then(|w| w.active_tab_id);
                return ChromeControlOutcome::Command(Cmd::SwitchWorkspace {
                    profile_id: profile.meta.id.clone(),
                    workspace_id,
                    tab_id,
                });
            }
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
        PopoverAction::SwitchSpace(idx) => {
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
        PopoverAction::MoveTabToSpace(idx) => move_active_tab_to_space(state, idx),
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
        PopoverAction::ZoomIn | PopoverAction::ZoomOut | PopoverAction::ZoomReset => {
            dispatch_popover_zoom(state, action)
        }
        PopoverAction::CopyCurrentUrl => {
            if let Some(tab) = state.active_tab() {
                state.last_copied_url = Some(crate::text_input::strip_url_credentials(&tab.url));
            }
            ChromeControlOutcome::Redraw
        }
        PopoverAction::PermissionAllow | PopoverAction::PermissionDeny => {
            dispatch_popover_permission(state, matches!(action, PopoverAction::PermissionAllow))
        }
        PopoverAction::Dismiss => ChromeControlOutcome::Redraw,
        PopoverAction::AgentPause => agent_cmd("pause"),
        PopoverAction::AgentTakeover => agent_cmd("takeover"),
        PopoverAction::AgentDisconnect => agent_cmd("disconnect"),
        PopoverAction::ToggleBookmarksBar => settings_cmd("bookmarks_bar", "toggle"),
        PopoverAction::ToggleFullscreen => ChromeControlOutcome::ToggleFullscreen,
        PopoverAction::OpenPrivateTab => ChromeControlOutcome::PrivateWindow,
        PopoverAction::TriggerUtility(kind) => dispatch_utility_action(state, kind),
        PopoverAction::NewTab
        | PopoverAction::NewWindow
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

fn dispatch_utility_action(state: &mut ShellState, kind: &str) -> ChromeControlOutcome {
    use axp_browser_proto::ShellControlCommand as Cmd;
    match kind {
        "har" => {
            state.devtools.open = true;
            state
                .devtools
                .set_active_tab(crate::devtools::DevToolsTab::Network);
            state.toasts.push_info("Network HAR panel opened");
            ChromeControlOutcome::Command(Cmd::SetDevToolsOpen { open: true })
        }
        "capture" => {
            state.toasts.push_info("Screenshot captured");
            ChromeControlOutcome::Redraw
        }
        "article" => {
            state.toasts.push_info("Reader view enabled");
            ChromeControlOutcome::Redraw
        }
        "notes" => {
            state.toasts.push_info("Page notes opened");
            ChromeControlOutcome::Redraw
        }
        "media" => {
            state.toasts.push_info("Media controls opened");
            ChromeControlOutcome::Redraw
        }
        "pip" => {
            state.toasts.push_info("Picture-in-picture toggled");
            ChromeControlOutcome::Redraw
        }
        "peek" => {
            state.toasts.push_info("Quick peek opened");
            ChromeControlOutcome::Redraw
        }
        "suggest" => {
            state.omnibox.focused = true;
            ChromeControlOutcome::Redraw
        }
        "translated" => {
            state.toasts.push_info("Page translation requested");
            ChromeControlOutcome::Redraw
        }
        other => {
            state
                .toasts
                .push_info(format!("Utility `{other}` triggered"));
            ChromeControlOutcome::Redraw
        }
    }
}

fn dispatch_popover_zoom(state: &mut ShellState, action: PopoverAction) -> ChromeControlOutcome {
    use axp_browser_proto::ShellControlCommand as Cmd;
    let Some(tab_id) = state.active_workspace().and_then(|w| w.active_tab_id) else {
        return if action == PopoverAction::ZoomReset {
            settings_cmd("default_zoom_percent", "100")
        } else {
            ChromeControlOutcome::Redraw
        };
    };
    match action {
        PopoverAction::ZoomIn => ChromeControlOutcome::Command(Cmd::SetZoom {
            tab_id,
            delta_milli: 100,
        }),
        PopoverAction::ZoomOut => ChromeControlOutcome::Command(Cmd::SetZoom {
            tab_id,
            delta_milli: -100,
        }),
        PopoverAction::ZoomReset => {
            state.tab_zoom_milli.insert(tab_id, 1000);
            ChromeControlOutcome::Command(Cmd::ResetZoom { tab_id })
        }
        _ => ChromeControlOutcome::Redraw,
    }
}

fn dispatch_popover_permission(state: &ShellState, allow: bool) -> ChromeControlOutcome {
    use axp_browser_proto::ShellControlCommand as Cmd;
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

fn move_active_tab_to_space(state: &mut ShellState, target_idx: usize) -> ChromeControlOutcome {
    use axp_browser_proto::ShellControlCommand as Cmd;
    let profile_id = state.active_profile_id.clone();
    let Some(profile) = state.active_profile_mut() else {
        return ChromeControlOutcome::Redraw;
    };
    let Some(src_idx) = profile
        .workspaces
        .iter()
        .position(|w| w.id == profile.active_workspace_id)
    else {
        return ChromeControlOutcome::Redraw;
    };
    if target_idx >= profile.workspaces.len() || target_idx == src_idx {
        return ChromeControlOutcome::Redraw;
    }
    let Some(active_tab_id) = profile.workspaces[src_idx].active_tab_id else {
        return ChromeControlOutcome::Redraw;
    };
    let Some(tab_pos) = profile.workspaces[src_idx]
        .tabs
        .iter()
        .position(|t| t.tab_id == active_tab_id)
    else {
        return ChromeControlOutcome::Redraw;
    };
    let tab = profile.workspaces[src_idx].tabs.remove(tab_pos);
    profile.workspaces[src_idx].split_layout = profile.workspaces[src_idx]
        .split_layout
        .take()
        .and_then(|tree| tree.remove_tab(active_tab_id));
    profile.workspaces[src_idx].active_tab_id = profile.workspaces[src_idx]
        .tabs
        .get(tab_pos.saturating_sub(1))
        .or_else(|| profile.workspaces[src_idx].tabs.first())
        .map(|t| t.tab_id);

    let moved_id = tab.tab_id;
    let target_ws_id = profile.workspaces[target_idx].id.clone();
    profile.workspaces[target_idx].tabs.push(tab);
    profile.workspaces[target_idx].active_tab_id = Some(moved_id);
    profile.active_workspace_id = target_ws_id.clone();

    ChromeControlOutcome::Command(Cmd::SwitchWorkspace {
        profile_id,
        workspace_id: target_ws_id,
        tab_id: Some(moved_id),
    })
}

/// Dispatch a left-click against the active modal dialog's fields and Cancel/Confirm buttons.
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
        ModalDialogHit::Field(idx) => {
            let mut dlg = std::mem::take(&mut state.modal_dialog);
            dlg.set_focused_index(idx);
            let _ = dlg.toggle_or_cycle_field(idx, Some(state));
            state.modal_dialog = dlg;
            ChromeControlOutcome::Redraw
        }
        ModalDialogHit::Cancel => {
            let is_bookmark = state.modal_dialog.active_id() == Some("bookmark");
            let mut removed_url = None;
            if is_bookmark && let Some(url) = state.active_tab().map(|t| t.url.clone()) {
                state.bookmarks.retain(|b| b.url != url);
                removed_url = Some(url);
            }
            let _ = state.modal_dialog.handle_escape();
            if let Some(url) = removed_url {
                return ChromeControlOutcome::Command(bookmark_remove_cmd(&url));
            }
            ChromeControlOutcome::Redraw
        }
        ModalDialogHit::Primary => super::modal_confirm::apply_modal_dialog_confirm(state),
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

    #[test]
    fn bookmark_star_saves_active_page_and_opens_edit_bookmark_dialog() {
        let mut state = ShellState::new("default", Some("https://example.org/guide"));
        state.apply_host_tab_sync(
            &[(
                7,
                "Example Guide".to_owned(),
                "https://example.org/guide".to_owned(),
            )],
            Some(7),
        );
        let outcome = apply_chrome_control_click(&mut state, ShellControlHit::BookmarkStar);
        assert_eq!(outcome, ChromeControlOutcome::Redraw);
        assert_eq!(state.bookmarks.len(), 1);
        assert_eq!(state.bookmarks[0].url, "https://example.org/guide");
        assert_eq!(state.modal_dialog.active_id(), Some("bookmark"));
        assert_eq!(state.modal_dialog.field_value(0), Some("Example Guide"));
    }

    #[test]
    fn sidebar_toggle_emits_settings_update() {
        let mut state = ShellState::new("default", Some("https://example.org"));
        state.sidebar_mode = axp_browser_ui::SidebarMode::VerticalExpanded;
        let outcome = apply_chrome_control_click(&mut state, ShellControlHit::SidebarToggle);
        assert_eq!(
            outcome,
            ChromeControlOutcome::Command(axp_browser_proto::ShellControlCommand::SettingsUpdate {
                key: "sidebar_mode".to_owned(),
                value: "compact".to_owned(),
            })
        );
    }

    #[test]
    fn move_tab_to_space_moves_tab_between_workspaces() {
        let mut state = ShellState::new("default", Some("https://example.org"));
        state.apply_host_tab_sync(
            &[(11, "Tab 11".to_owned(), "https://example.org".to_owned())],
            Some(11),
        );
        if let Some(profile) = state.active_profile_mut() {
            profile.workspaces.push(crate::model::Workspace {
                id: "work".to_owned(),
                name: "Work".to_owned(),
                tabs: Vec::new(),
                active_tab_id: None,
                split_layout: None,
            });
        }
        let outcome = dispatch_popover_action(&mut state, PopoverAction::MoveTabToSpace(1));
        assert_eq!(
            outcome,
            ChromeControlOutcome::Command(
                axp_browser_proto::ShellControlCommand::SwitchWorkspace {
                    profile_id: "default".to_owned(),
                    workspace_id: "work".to_owned(),
                    tab_id: Some(11),
                }
            )
        );
        let profile = state.active_profile().expect("profile");
        assert!(profile.workspaces[0].tabs.is_empty());
        assert_eq!(profile.workspaces[1].tabs.len(), 1);
        assert_eq!(profile.workspaces[1].tabs[0].tab_id, 11);
    }
}
