//! Direct dispatch for all 44 Wave 1 daily-driver `browser.*` capabilities.

use axp_browser_proto::{
    BROWSER_BOOKMARKS_ADD, BROWSER_BOOKMARKS_EDIT, BROWSER_BOOKMARKS_EXPORT,
    BROWSER_BOOKMARKS_FOLDER_CREATE, BROWSER_BOOKMARKS_FOLDER_REMOVE, BROWSER_BOOKMARKS_IMPORT,
    BROWSER_BOOKMARKS_LIST, BROWSER_BOOKMARKS_MOVE, BROWSER_BOOKMARKS_REMOVE,
    BROWSER_BOOKMARKS_SEARCH, BROWSER_HISTORY_CLEAR, BROWSER_HISTORY_DELETE_ENTRY,
    BROWSER_HISTORY_LIST, BROWSER_HISTORY_RESTORE, BROWSER_HISTORY_REVISIT, BROWSER_HISTORY_SEARCH,
    BROWSER_SETTINGS_ACCESSIBILITY_APPEARANCE, BROWSER_SETTINGS_ACCESSIBILITY_KEYBOARD_NAV,
    BROWSER_SETTINGS_ACCESSIBILITY_READER_MODE, BROWSER_SETTINGS_ACCESSIBILITY_ZOOM,
    BROWSER_SETTINGS_MODIFY, BROWSER_SETTINGS_READ, BROWSER_SETTINGS_RESET,
    BROWSER_SETTINGS_SEARCH, BROWSER_TAB_GROUPS_ADD_TAB, BROWSER_TAB_GROUPS_CLOSE,
    BROWSER_TAB_GROUPS_COLLAPSE, BROWSER_TAB_GROUPS_CREATE, BROWSER_TAB_GROUPS_EXPAND,
    BROWSER_TAB_GROUPS_MOVE, BROWSER_TAB_GROUPS_REMOVE_TAB, BROWSER_TAB_GROUPS_RENAME,
    BROWSER_TAB_GROUPS_RESTORE, BROWSER_TAB_GROUPS_SAVE, BROWSER_TAB_GROUPS_SET_COLOR,
    BROWSER_TAB_GROUPS_UNGROUP, BROWSER_WORKSPACES_CREATE, BROWSER_WORKSPACES_DELETE,
    BROWSER_WORKSPACES_LIST, BROWSER_WORKSPACES_ORGANIZE, BROWSER_WORKSPACES_RENAME,
    BROWSER_WORKSPACES_RESTORE, BROWSER_WORKSPACES_SAVE, BROWSER_WORKSPACES_SWITCH,
};
use axp_core::{Error as AxpError, InProcessOutput};
use serde_json::Value;

use crate::adapter::EngineAdapter;
use crate::server::provider::daily::{bookmarks, history, settings, tab_groups, workspaces};
use crate::server::state::BrowserServerState;

fn unwrap_output(res: Result<InProcessOutput, AxpError>) -> Result<Value, AxpError> {
    let output = res?;
    output.result.ok_or_else(|| AxpError::ExecutionFailed {
        reason: "daily capability returned empty output".to_owned(),
    })
}

/// Dispatch a Wave 1 daily-driver capability name to its handler if matched.
pub(crate) async fn dispatch_daily_wave1<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Option<Result<Value, AxpError>> {
    if let Some(res) = dispatch_bookmarks(state, name, params).await {
        return Some(unwrap_output(res));
    }
    if let Some(res) = dispatch_history(state, name, params).await {
        return Some(unwrap_output(res));
    }
    if let Some(res) = dispatch_tab_groups(state, name, params).await {
        return Some(unwrap_output(res));
    }
    if let Some(res) = dispatch_workspaces(state, name, params).await {
        return Some(unwrap_output(res));
    }
    dispatch_settings(state, name, params)
        .await
        .map(unwrap_output)
}

async fn dispatch_bookmarks<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Option<Result<InProcessOutput, AxpError>> {
    let res = match name {
        BROWSER_BOOKMARKS_LIST => bookmarks::handle_bookmarks_list(state, params).await,
        BROWSER_BOOKMARKS_SEARCH => bookmarks::handle_bookmarks_search(state, params).await,
        BROWSER_BOOKMARKS_ADD => bookmarks::handle_bookmarks_add(state, params).await,
        BROWSER_BOOKMARKS_EDIT => bookmarks::handle_bookmarks_edit(state, params).await,
        BROWSER_BOOKMARKS_MOVE => bookmarks::handle_bookmarks_move(state, params).await,
        BROWSER_BOOKMARKS_REMOVE => bookmarks::handle_bookmarks_remove(state, params).await,
        BROWSER_BOOKMARKS_FOLDER_CREATE => {
            bookmarks::handle_bookmarks_folder_create(state, params).await
        }
        BROWSER_BOOKMARKS_FOLDER_REMOVE => {
            bookmarks::handle_bookmarks_folder_remove(state, params).await
        }
        BROWSER_BOOKMARKS_IMPORT => bookmarks::handle_bookmarks_import(state, params).await,
        BROWSER_BOOKMARKS_EXPORT => bookmarks::handle_bookmarks_export(state, params).await,
        _ => return None,
    };
    Some(res)
}

async fn dispatch_history<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Option<Result<InProcessOutput, AxpError>> {
    let res = match name {
        BROWSER_HISTORY_SEARCH => history::handle_history_search(state, params).await,
        BROWSER_HISTORY_LIST => history::handle_history_list(state, params).await,
        BROWSER_HISTORY_REVISIT => history::handle_history_revisit(state, params).await,
        BROWSER_HISTORY_RESTORE => history::handle_history_restore(state, params).await,
        BROWSER_HISTORY_DELETE_ENTRY => history::handle_history_delete_entry(state, params).await,
        BROWSER_HISTORY_CLEAR => history::handle_history_clear(state, params).await,
        _ => return None,
    };
    Some(res)
}

async fn dispatch_tab_groups<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Option<Result<InProcessOutput, AxpError>> {
    let res = match name {
        BROWSER_TAB_GROUPS_CREATE => tab_groups::handle_tab_groups_create(state, params).await,
        BROWSER_TAB_GROUPS_RENAME => tab_groups::handle_tab_groups_rename(state, params).await,
        BROWSER_TAB_GROUPS_SET_COLOR => {
            tab_groups::handle_tab_groups_set_color(state, params).await
        }
        BROWSER_TAB_GROUPS_COLLAPSE => tab_groups::handle_tab_groups_collapse(state, params).await,
        BROWSER_TAB_GROUPS_EXPAND => tab_groups::handle_tab_groups_expand(state, params).await,
        BROWSER_TAB_GROUPS_ADD_TAB => tab_groups::handle_tab_groups_add_tab(state, params).await,
        BROWSER_TAB_GROUPS_REMOVE_TAB => {
            tab_groups::handle_tab_groups_remove_tab(state, params).await
        }
        BROWSER_TAB_GROUPS_UNGROUP => tab_groups::handle_tab_groups_ungroup(state, params).await,
        BROWSER_TAB_GROUPS_MOVE => tab_groups::handle_tab_groups_move(state, params).await,
        BROWSER_TAB_GROUPS_SAVE => tab_groups::handle_tab_groups_save(state, params).await,
        BROWSER_TAB_GROUPS_RESTORE => tab_groups::handle_tab_groups_restore(state, params).await,
        BROWSER_TAB_GROUPS_CLOSE => tab_groups::handle_tab_groups_close(state, params).await,
        _ => return None,
    };
    Some(res)
}

async fn dispatch_workspaces<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Option<Result<InProcessOutput, AxpError>> {
    let res = match name {
        BROWSER_WORKSPACES_LIST => workspaces::handle_workspaces_list(state, params).await,
        BROWSER_WORKSPACES_CREATE => workspaces::handle_workspaces_create(state, params).await,
        BROWSER_WORKSPACES_RENAME => workspaces::handle_workspaces_rename(state, params).await,
        BROWSER_WORKSPACES_SWITCH => workspaces::handle_workspaces_switch(state, params).await,
        BROWSER_WORKSPACES_ORGANIZE => workspaces::handle_workspaces_organize(state, params).await,
        BROWSER_WORKSPACES_SAVE => workspaces::handle_workspaces_save(state, params).await,
        BROWSER_WORKSPACES_RESTORE => workspaces::handle_workspaces_restore(state, params).await,
        BROWSER_WORKSPACES_DELETE => workspaces::handle_workspaces_delete(state, params).await,
        _ => return None,
    };
    Some(res)
}

async fn dispatch_settings<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Option<Result<InProcessOutput, AxpError>> {
    let res = match name {
        BROWSER_SETTINGS_READ => settings::handle_settings_read(state, params).await,
        BROWSER_SETTINGS_SEARCH => settings::handle_settings_search(state, params).await,
        BROWSER_SETTINGS_MODIFY => settings::handle_settings_modify(state, params).await,
        BROWSER_SETTINGS_RESET => settings::handle_settings_reset(state, params).await,
        BROWSER_SETTINGS_ACCESSIBILITY_ZOOM => {
            settings::handle_settings_accessibility_zoom(state, params).await
        }
        BROWSER_SETTINGS_ACCESSIBILITY_READER_MODE => {
            settings::handle_settings_accessibility_reader_mode(state, params).await
        }
        BROWSER_SETTINGS_ACCESSIBILITY_KEYBOARD_NAV => {
            settings::handle_settings_accessibility_keyboard_nav(state, params).await
        }
        BROWSER_SETTINGS_ACCESSIBILITY_APPEARANCE => {
            settings::handle_settings_accessibility_appearance(state, params).await
        }
        _ => return None,
    };
    Some(res)
}
