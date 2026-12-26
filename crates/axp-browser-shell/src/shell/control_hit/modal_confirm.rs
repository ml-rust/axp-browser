//! Modal dialog confirmation handlers wired to authoritative host commands and state.

use axp_browser_proto::ShellControlCommand as Cmd;

use crate::model::{ProfileMeta, ShellState, Workspace};

use super::actions::{
    ChromeControlOutcome, PopoverAction, bookmark_add_cmd, dispatch_popover_action,
};

/// Confirm the active modal dialog, persisting form edits and returning the authoritative outcome.
pub(crate) fn apply_modal_dialog_confirm(state: &mut ShellState) -> ChromeControlOutcome {
    let active_id = state.modal_dialog.active_id().map(str::to_owned);
    let field_vals: Vec<String> = state.modal_dialog.field_values().to_vec();
    let target_route = active_id
        .as_deref()
        .and_then(crate::dialog_specs::dialog_spec)
        .map(|s| s.target_route);
    state.modal_dialog.close();

    match active_id.as_deref() {
        Some("bookmark") => return confirm_bookmark_dialog(state, &field_vals),
        Some("create-profile") => return confirm_create_profile_dialog(state, &field_vals),
        Some("edit-profile") => return confirm_edit_profile_dialog(state, &field_vals),
        Some("delete-profile") => return confirm_delete_profile_dialog(state),
        Some("create-space") => return confirm_create_space_dialog(state, &field_vals),
        Some("edit-space") => return confirm_edit_space_dialog(state, &field_vals),
        Some("clear") => return confirm_clear_data_dialog(state, &field_vals),
        Some("save" | "print") => return ChromeControlOutcome::SavePage,
        _ => {}
    }
    target_route
        .and_then(PopoverAction::parse)
        .map_or(ChromeControlOutcome::Redraw, |action| {
            dispatch_popover_action(state, action)
        })
}

fn confirm_bookmark_dialog(state: &mut ShellState, field_vals: &[String]) -> ChromeControlOutcome {
    if let Some(tab) = state.active_tab().cloned() {
        let title = field_vals
            .first()
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .unwrap_or(tab.title.as_str())
            .to_owned();
        let folder = field_vals
            .get(1)
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let cmd = bookmark_add_cmd(&tab.url, &title, folder.as_deref());
        if let Some(existing) = state.bookmarks.iter_mut().find(|b| b.url == tab.url) {
            existing.title = title;
            existing.folder = folder;
        } else {
            state.bookmarks.push(crate::bookmarks::BookmarkEntry {
                title,
                url: tab.url,
                folder,
            });
        }
        return ChromeControlOutcome::Command(cmd);
    }
    ChromeControlOutcome::Redraw
}

fn confirm_create_profile_dialog(
    state: &mut ShellState,
    field_vals: &[String],
) -> ChromeControlOutcome {
    let raw_name = field_vals
        .first()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .unwrap_or("New Profile");
    let slug: String = raw_name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect();
    let base_id = if slug.is_empty() {
        format!("profile-{}", state.profiles.len() + 1)
    } else {
        slug
    };
    let mut id = base_id.clone();
    let mut suffix = 2usize;
    while state.profiles.iter().any(|p| p.meta.id == id) {
        id = format!("{base_id}-{suffix}");
        suffix += 1;
    }
    let initials: String = raw_name
        .split_whitespace()
        .filter_map(|w| w.chars().next())
        .take(2)
        .map(|c| c.to_ascii_uppercase())
        .collect();
    let initials = if initials.is_empty() {
        "NP".to_owned()
    } else {
        initials
    };
    let meta = ProfileMeta {
        id: id.clone(),
        display_name: raw_name.to_owned(),
        initials,
        accent_rgb: [0x2a, 0x9d, 0x8f],
        tint_rgb: [0x12, 0x3b, 0x35],
        is_ephemeral: false,
    };
    let ws = Workspace {
        id: "main".to_owned(),
        name: "Main".to_owned(),
        tabs: Vec::new(),
        active_tab_id: None,
        split_layout: None,
    };
    state.add_profile(meta, ws);
    let _ = state.switch_to(&id, "main", None);
    ChromeControlOutcome::Command(Cmd::SwitchWorkspace {
        profile_id: id,
        workspace_id: "main".to_owned(),
        tab_id: None,
    })
}

fn confirm_edit_profile_dialog(
    state: &mut ShellState,
    field_vals: &[String],
) -> ChromeControlOutcome {
    if let Some(name) = field_vals
        .first()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        && let Some(p) = state.active_profile_mut()
    {
        p.meta.display_name = name.to_owned();
    }
    ChromeControlOutcome::Redraw
}

fn confirm_delete_profile_dialog(state: &mut ShellState) -> ChromeControlOutcome {
    if state.profiles.len() > 1 {
        let active_id = state.active_profile_id.clone();
        state.profiles.retain(|p| p.meta.id != active_id);
        if let Some(first) = state.profiles.first() {
            let profile_id = first.meta.id.clone();
            let workspace_id = first.active_workspace_id.clone();
            let tab_id = first
                .workspaces
                .iter()
                .find(|w| w.id == workspace_id)
                .and_then(|w| w.active_tab_id);
            let _ = state.switch_to(&profile_id, &workspace_id, tab_id);
            return ChromeControlOutcome::Command(Cmd::SwitchWorkspace {
                profile_id,
                workspace_id,
                tab_id,
            });
        }
    }
    ChromeControlOutcome::Redraw
}

fn confirm_create_space_dialog(
    state: &mut ShellState,
    field_vals: &[String],
) -> ChromeControlOutcome {
    let raw_name = field_vals
        .first()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .unwrap_or("New Space");
    let profile_id = state.active_profile_id.clone();
    let Some(profile) = state.active_profile_mut() else {
        return ChromeControlOutcome::Redraw;
    };
    let slug: String = raw_name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect();
    let base_id = if slug.is_empty() {
        format!("space-{}", profile.workspaces.len() + 1)
    } else {
        slug
    };
    let mut ws_id = base_id.clone();
    let mut suffix = 2usize;
    while profile.workspaces.iter().any(|w| w.id == ws_id) {
        ws_id = format!("{base_id}-{suffix}");
        suffix += 1;
    }
    profile.workspaces.push(Workspace {
        id: ws_id.clone(),
        name: raw_name.to_owned(),
        tabs: Vec::new(),
        active_tab_id: None,
        split_layout: None,
    });
    profile.active_workspace_id = ws_id.clone();
    ChromeControlOutcome::Command(Cmd::SwitchWorkspace {
        profile_id,
        workspace_id: ws_id,
        tab_id: None,
    })
}

fn confirm_edit_space_dialog(
    state: &mut ShellState,
    field_vals: &[String],
) -> ChromeControlOutcome {
    let profile_id = state.active_profile_id.clone();
    if let Some(name) = field_vals
        .first()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        && let Some(ws) = state.active_workspace_mut()
    {
        ws.name = name.to_owned();
        let workspace_id = ws.id.clone();
        let tab_id = ws.active_tab_id;
        return ChromeControlOutcome::Command(Cmd::SwitchWorkspace {
            profile_id,
            workspace_id,
            tab_id,
        });
    }
    ChromeControlOutcome::Redraw
}

fn confirm_clear_data_dialog(
    state: &mut ShellState,
    field_vals: &[String],
) -> ChromeControlOutcome {
    let clear_history = field_vals.get(1).is_none_or(|v| v != "false");
    let clear_cookies = field_vals.get(3).is_some_and(|v| v == "true");
    if clear_history {
        state.history.clear();
    }
    if clear_cookies {
        state.pending_control_commands.push(Cmd::ClearPermissions);
    }
    ChromeControlOutcome::Command(Cmd::ClearDownloads)
}
