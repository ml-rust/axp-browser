//! Direct dispatch for all 44 Wave 2a daily-driver `browser.*` capabilities.

use axp_browser_proto::{
    BROWSER_DOWNLOADS_CANCEL, BROWSER_DOWNLOADS_CLEAR_COMPLETED,
    BROWSER_DOWNLOADS_DIRECTORY_PICKER_OPEN, BROWSER_DOWNLOADS_DISCARD_DANGEROUS,
    BROWSER_DOWNLOADS_DRAG_FILE_UPLOAD, BROWSER_DOWNLOADS_FILE_PICKER_OPEN,
    BROWSER_DOWNLOADS_INSPECT, BROWSER_DOWNLOADS_KEEP_DANGEROUS, BROWSER_DOWNLOADS_LIST,
    BROWSER_DOWNLOADS_LOCATE, BROWSER_DOWNLOADS_OPEN_DOWNLOADED_FILE, BROWSER_DOWNLOADS_PAUSE,
    BROWSER_DOWNLOADS_REMOVE_ENTRY, BROWSER_DOWNLOADS_RESUME, BROWSER_DOWNLOADS_RETRY,
    BROWSER_DOWNLOADS_SAVE_FILE_PICKER_OPEN, BROWSER_DOWNLOADS_SET_DEFAULT_DIR,
    BROWSER_DOWNLOADS_START, BROWSER_PROFILES_CONFIGURE, BROWSER_PROFILES_CREATE,
    BROWSER_PROFILES_DELETE, BROWSER_PROFILES_ISOLATE, BROWSER_PROFILES_LIST,
    BROWSER_PROFILES_SWITCH, BROWSER_WINDOWS_ALWAYS_ON_TOP_TOGGLE, BROWSER_WINDOWS_CLOSE,
    BROWSER_WINDOWS_CREATE, BROWSER_WINDOWS_CREATE_INCOGNITO, BROWSER_WINDOWS_EXIT_FULLSCREEN,
    BROWSER_WINDOWS_EXIT_POINTER_LOCK, BROWSER_WINDOWS_FOCUS, BROWSER_WINDOWS_FULLSCREEN,
    BROWSER_WINDOWS_LIST, BROWSER_WINDOWS_MAXIMIZE, BROWSER_WINDOWS_MERGE_WINDOWS,
    BROWSER_WINDOWS_MINIMIZE, BROWSER_WINDOWS_MOVE, BROWSER_WINDOWS_RESIZE,
    BROWSER_WINDOWS_RESTORE_CLOSED, BROWSER_WINDOWS_SPLIT_VIEW, BROWSER_WINDOWS_SPLIT_VIEW_CLOSE,
    BROWSER_WINDOWS_SPLIT_VIEW_RESIZE, BROWSER_WINDOWS_SPLIT_VIEW_SWAP, BROWSER_WINDOWS_TILE,
};
use axp_core::{Error as AxpError, InProcessOutput};
use serde_json::Value;

use crate::adapter::EngineAdapter;
use crate::server::provider::daily_wave2::{
    downloads, downloads_pickers, profiles, windows, windows_layout,
};
use crate::server::state::BrowserServerState;

fn unwrap_output(res: Result<InProcessOutput, AxpError>) -> Result<Value, AxpError> {
    let output = res?;
    output.result.ok_or_else(|| AxpError::ExecutionFailed {
        reason: "daily wave2a capability returned empty output".to_owned(),
    })
}

/// Dispatch a Wave 2a daily-driver capability name to its handler if matched.
pub(crate) async fn dispatch_daily_wave2a<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Option<Result<Value, AxpError>> {
    if let Some(res) = dispatch_downloads(state, name, params).await {
        return Some(unwrap_output(res));
    }
    if let Some(res) = dispatch_profiles(state, name, params).await {
        return Some(unwrap_output(res));
    }
    dispatch_windows(state, name, params)
        .await
        .map(unwrap_output)
}

async fn dispatch_downloads<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Option<Result<InProcessOutput, AxpError>> {
    let res = match name {
        BROWSER_DOWNLOADS_LIST => downloads::handle_downloads_list(state, params).await,
        BROWSER_DOWNLOADS_START => downloads::handle_downloads_start(state, params).await,
        BROWSER_DOWNLOADS_PAUSE => downloads::handle_downloads_pause(state, params).await,
        BROWSER_DOWNLOADS_RESUME => downloads::handle_downloads_resume(state, params).await,
        BROWSER_DOWNLOADS_CANCEL => downloads::handle_downloads_cancel(state, params).await,
        BROWSER_DOWNLOADS_RETRY => downloads::handle_downloads_retry(state, params).await,
        BROWSER_DOWNLOADS_LOCATE => downloads::handle_downloads_locate(state, params).await,
        BROWSER_DOWNLOADS_INSPECT => downloads::handle_downloads_inspect(state, params).await,
        BROWSER_DOWNLOADS_REMOVE_ENTRY => {
            downloads::handle_downloads_remove_entry(state, params).await
        }
        BROWSER_DOWNLOADS_CLEAR_COMPLETED => {
            downloads::handle_downloads_clear_completed(state, params).await
        }
        BROWSER_DOWNLOADS_FILE_PICKER_OPEN => {
            downloads_pickers::handle_file_picker_open(state, params).await
        }
        BROWSER_DOWNLOADS_DIRECTORY_PICKER_OPEN => {
            downloads_pickers::handle_directory_picker_open(state, params).await
        }
        BROWSER_DOWNLOADS_SAVE_FILE_PICKER_OPEN => {
            downloads_pickers::handle_save_file_picker_open(state, params).await
        }
        BROWSER_DOWNLOADS_DRAG_FILE_UPLOAD => {
            downloads_pickers::handle_drag_file_upload(state, params).await
        }
        BROWSER_DOWNLOADS_KEEP_DANGEROUS => {
            downloads_pickers::handle_keep_dangerous(state, params).await
        }
        BROWSER_DOWNLOADS_DISCARD_DANGEROUS => {
            downloads_pickers::handle_discard_dangerous(state, params).await
        }
        BROWSER_DOWNLOADS_OPEN_DOWNLOADED_FILE => {
            downloads_pickers::handle_open_downloaded_file(state, params).await
        }
        BROWSER_DOWNLOADS_SET_DEFAULT_DIR => {
            downloads_pickers::handle_set_default_dir(state, params).await
        }
        _ => return None,
    };
    Some(res)
}

async fn dispatch_profiles<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Option<Result<InProcessOutput, AxpError>> {
    let res = match name {
        BROWSER_PROFILES_LIST => profiles::handle_profiles_list(state, params).await,
        BROWSER_PROFILES_CREATE => profiles::handle_profiles_create(state, params).await,
        BROWSER_PROFILES_SWITCH => profiles::handle_profiles_switch(state, params).await,
        BROWSER_PROFILES_CONFIGURE => profiles::handle_profiles_configure(state, params).await,
        BROWSER_PROFILES_ISOLATE => profiles::handle_profiles_isolate(state, params).await,
        BROWSER_PROFILES_DELETE => profiles::handle_profiles_delete(state, params).await,
        _ => return None,
    };
    Some(res)
}

async fn dispatch_windows<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Option<Result<InProcessOutput, AxpError>> {
    let res = match name {
        BROWSER_WINDOWS_CREATE => windows::handle_windows_create(state, params).await,
        BROWSER_WINDOWS_CREATE_INCOGNITO => {
            windows::handle_windows_create_incognito(state, params).await
        }
        BROWSER_WINDOWS_CLOSE => windows::handle_windows_close(state, params).await,
        BROWSER_WINDOWS_FOCUS => windows::handle_windows_focus(state, params).await,
        BROWSER_WINDOWS_LIST => windows::handle_windows_list(state, params).await,
        BROWSER_WINDOWS_RESIZE => windows::handle_windows_resize(state, params).await,
        BROWSER_WINDOWS_MOVE => windows::handle_windows_move(state, params).await,
        BROWSER_WINDOWS_MINIMIZE => windows::handle_windows_minimize(state, params).await,
        BROWSER_WINDOWS_MAXIMIZE => windows::handle_windows_maximize(state, params).await,
        BROWSER_WINDOWS_FULLSCREEN => windows::handle_windows_fullscreen(state, params).await,
        BROWSER_WINDOWS_SPLIT_VIEW => windows_layout::handle_split_view(state, params).await,
        BROWSER_WINDOWS_TILE => windows_layout::handle_tile(state, params).await,
        BROWSER_WINDOWS_RESTORE_CLOSED => {
            windows_layout::handle_restore_closed(state, params).await
        }
        BROWSER_WINDOWS_SPLIT_VIEW_RESIZE => {
            windows_layout::handle_split_view_resize(state, params).await
        }
        BROWSER_WINDOWS_SPLIT_VIEW_SWAP => {
            windows_layout::handle_split_view_swap(state, params).await
        }
        BROWSER_WINDOWS_SPLIT_VIEW_CLOSE => {
            windows_layout::handle_split_view_close(state, params).await
        }
        BROWSER_WINDOWS_MERGE_WINDOWS => windows_layout::handle_merge_windows(state, params).await,
        BROWSER_WINDOWS_EXIT_FULLSCREEN => {
            windows_layout::handle_exit_fullscreen(state, params).await
        }
        BROWSER_WINDOWS_EXIT_POINTER_LOCK => {
            windows_layout::handle_exit_pointer_lock(state, params).await
        }
        BROWSER_WINDOWS_ALWAYS_ON_TOP_TOGGLE => {
            windows_layout::handle_always_on_top_toggle(state, params).await
        }
        _ => return None,
    };
    Some(res)
}
