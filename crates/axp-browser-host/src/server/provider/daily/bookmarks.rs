//! Handlers for `browser.bookmarks.*` Wave 1 daily-driver capabilities.

use axp_browser_proto::{
    BROWSER_BOOKMARKS_ADD, BROWSER_BOOKMARKS_EDIT, BROWSER_BOOKMARKS_EXPORT,
    BROWSER_BOOKMARKS_FOLDER_CREATE, BROWSER_BOOKMARKS_FOLDER_REMOVE, BROWSER_BOOKMARKS_IMPORT,
    BROWSER_BOOKMARKS_LIST, BROWSER_BOOKMARKS_MOVE, BROWSER_BOOKMARKS_REMOVE,
    BROWSER_BOOKMARKS_SEARCH,
};
use axp_browser_store::{StoreError, StoredBookmark, StoredBookmarkFolder};
use axp_core::{Error as AxpError, InProcessOutput};
use serde_json::{Value, json};

use crate::adapter::EngineAdapter;
use crate::server::provider::handlers::check_cap;
use crate::server::provider::mutation_safety::optional_bool;
use crate::server::provider::schemas::{invalid_params, optional_str, optional_u32, require_str};
use crate::server::state::BrowserServerState;

fn map_store_err(err: StoreError) -> AxpError {
    AxpError::ExecutionFailed {
        reason: err.to_string(),
    }
}

/// List bookmarks and bookmark folders, optionally filtered by `folder_id`.
pub(crate) async fn handle_bookmarks_list<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(state, state.default_profile_id(), BROWSER_BOOKMARKS_LIST)?;
    let folder_filter = optional_str(params, "folder_id")?;
    let store = state.daily_store().store();
    let folders = store.list_bookmark_folders().map_err(map_store_err)?;
    let bookmarks: Vec<StoredBookmark> = store
        .list_bookmarks()
        .map_err(map_store_err)?
        .into_iter()
        .filter(|b| folder_filter.is_none_or(|fid| b.folder_id.as_deref() == Some(fid)))
        .collect();
    InProcessOutput::json(&json!({
        "revision": state.daily_store().revision(),
        "folders": folders,
        "bookmarks": bookmarks,
        "count": bookmarks.len(),
    }))
}

/// Search bookmarks by case-insensitive substring match on title or URL.
pub(crate) async fn handle_bookmarks_search<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(state, state.default_profile_id(), BROWSER_BOOKMARKS_SEARCH)?;
    let query = require_str(params, "query")?;
    let matches = state
        .daily_store()
        .store()
        .search_bookmarks(query)
        .map_err(map_store_err)?;
    InProcessOutput::json(&json!({
        "revision": state.daily_store().revision(),
        "query": query,
        "count": matches.len(),
        "bookmarks": matches,
    }))
}

/// Add a new bookmark record.
pub(crate) async fn handle_bookmarks_add<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(state, state.default_profile_id(), BROWSER_BOOKMARKS_ADD)?;
    let title = require_str(params, "title")?;
    let url = require_str(params, "url")?;
    let folder_id = optional_str(params, "folder_id")?.map(str::to_owned);
    let order = optional_u32(params, "order")?.unwrap_or(0);
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let daily = state.daily_store();
    let bookmark = StoredBookmark {
        id: daily.next_id("bm"),
        title: title.to_owned(),
        url: url.to_owned(),
        folder_id,
        order,
        created_at_millis: daily.now_millis(),
    };
    if dry_run {
        return InProcessOutput::json(&json!({
            "dry_run": true,
            "revision": daily.revision(),
            "bookmark": bookmark,
        }));
    }
    daily
        .store()
        .save_bookmark(&bookmark)
        .map_err(map_store_err)?;
    let revision = daily.bump_revision();
    InProcessOutput::json(&json!({
        "revision": revision,
        "bookmark": bookmark,
    }))
}

/// Edit an existing bookmark's title, URL, folder, or order.
pub(crate) async fn handle_bookmarks_edit<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(state, state.default_profile_id(), BROWSER_BOOKMARKS_EDIT)?;
    let id = require_str(params, "id")?;
    let title = optional_str(params, "title")?;
    let url = optional_str(params, "url")?;
    let order = optional_u32(params, "order")?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let daily = state.daily_store();
    let mut bookmark = daily
        .store()
        .get_bookmark(id)
        .map_err(map_store_err)?
        .ok_or_else(|| invalid_params(format!("unknown bookmark id `{id}`")))?;
    if let Some(t) = title {
        bookmark.title = t.to_owned();
    }
    if let Some(u) = url {
        bookmark.url = u.to_owned();
    }
    if let Some(o) = order {
        bookmark.order = o;
    }
    if dry_run {
        return InProcessOutput::json(&json!({
            "dry_run": true,
            "revision": daily.revision(),
            "bookmark": bookmark,
        }));
    }
    daily
        .store()
        .save_bookmark(&bookmark)
        .map_err(map_store_err)?;
    let revision = daily.bump_revision();
    InProcessOutput::json(&json!({
        "revision": revision,
        "bookmark": bookmark,
    }))
}

/// Move a bookmark to another folder and/or display order.
pub(crate) async fn handle_bookmarks_move<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(state, state.default_profile_id(), BROWSER_BOOKMARKS_MOVE)?;
    let id = require_str(params, "id")?;
    let folder_id = optional_str(params, "folder_id")?.map(str::to_owned);
    let order = optional_u32(params, "order")?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let daily = state.daily_store();
    let mut bookmark = daily
        .store()
        .get_bookmark(id)
        .map_err(map_store_err)?
        .ok_or_else(|| invalid_params(format!("unknown bookmark id `{id}`")))?;
    bookmark.folder_id = folder_id;
    if let Some(o) = order {
        bookmark.order = o;
    }
    if dry_run {
        return InProcessOutput::json(&json!({
            "dry_run": true,
            "revision": daily.revision(),
            "bookmark": bookmark,
        }));
    }
    daily
        .store()
        .save_bookmark(&bookmark)
        .map_err(map_store_err)?;
    let revision = daily.bump_revision();
    InProcessOutput::json(&json!({
        "revision": revision,
        "bookmark": bookmark,
    }))
}

/// Remove a bookmark by `id`.
pub(crate) async fn handle_bookmarks_remove<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(state, state.default_profile_id(), BROWSER_BOOKMARKS_REMOVE)?;
    let id = require_str(params, "id")?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let daily = state.daily_store();
    let existing = daily
        .store()
        .get_bookmark(id)
        .map_err(map_store_err)?
        .ok_or_else(|| invalid_params(format!("unknown bookmark id `{id}`")))?;
    if dry_run {
        return InProcessOutput::json(&json!({
            "dry_run": true,
            "revision": daily.revision(),
            "removed": existing,
        }));
    }
    let removed = daily.store().remove_bookmark(id).map_err(map_store_err)?;
    let revision = daily.bump_revision();
    InProcessOutput::json(&json!({
        "revision": revision,
        "removed": removed,
    }))
}

/// Create a new bookmark folder.
pub(crate) async fn handle_bookmarks_folder_create<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_BOOKMARKS_FOLDER_CREATE,
    )?;
    let name = require_str(params, "name")?;
    let parent_id = optional_str(params, "parent_id")?.map(str::to_owned);
    let order = optional_u32(params, "order")?.unwrap_or(0);
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let daily = state.daily_store();
    let folder = StoredBookmarkFolder {
        id: daily.next_id("bmf"),
        name: name.to_owned(),
        parent_id,
        order,
        created_at_millis: daily.now_millis(),
    };
    if dry_run {
        return InProcessOutput::json(&json!({
            "dry_run": true,
            "revision": daily.revision(),
            "folder": folder,
        }));
    }
    daily
        .store()
        .save_bookmark_folder(&folder)
        .map_err(map_store_err)?;
    let revision = daily.bump_revision();
    InProcessOutput::json(&json!({
        "revision": revision,
        "folder": folder,
    }))
}

/// Remove a bookmark folder by `id`.
pub(crate) async fn handle_bookmarks_folder_remove<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_BOOKMARKS_FOLDER_REMOVE,
    )?;
    let id = require_str(params, "id")?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let daily = state.daily_store();
    let existing = daily
        .store()
        .get_bookmark_folder(id)
        .map_err(map_store_err)?
        .ok_or_else(|| invalid_params(format!("unknown bookmark folder id `{id}`")))?;
    if dry_run {
        return InProcessOutput::json(&json!({
            "dry_run": true,
            "revision": daily.revision(),
            "removed": existing,
        }));
    }
    let removed = daily
        .store()
        .remove_bookmark_folder(id)
        .map_err(map_store_err)?;
    let revision = daily.bump_revision();
    InProcessOutput::json(&json!({
        "revision": revision,
        "removed": removed,
    }))
}

/// Import bookmark folders and bookmarks atomically.
pub(crate) async fn handle_bookmarks_import<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(state, state.default_profile_id(), BROWSER_BOOKMARKS_IMPORT)?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let folders: Vec<StoredBookmarkFolder> = match params.get("folders") {
        Some(v) => serde_json::from_value(v.clone())
            .map_err(|err| invalid_params(format!("invalid `folders`: {err}")))?,
        None => Vec::new(),
    };
    let bookmarks: Vec<StoredBookmark> = match params.get("bookmarks") {
        Some(v) => serde_json::from_value(v.clone())
            .map_err(|err| invalid_params(format!("invalid `bookmarks`: {err}")))?,
        None => Vec::new(),
    };
    let daily = state.daily_store();
    if dry_run {
        return InProcessOutput::json(&json!({
            "dry_run": true,
            "revision": daily.revision(),
            "imported_folders": folders.len(),
            "imported_bookmarks": bookmarks.len(),
        }));
    }
    daily
        .store()
        .import_bookmarks(&folders, &bookmarks)
        .map_err(map_store_err)?;
    let revision = daily.bump_revision();
    InProcessOutput::json(&json!({
        "revision": revision,
        "imported_folders": folders.len(),
        "imported_bookmarks": bookmarks.len(),
    }))
}

/// Export all bookmark folders and bookmarks as a consistent snapshot.
pub(crate) async fn handle_bookmarks_export<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    _params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(state, state.default_profile_id(), BROWSER_BOOKMARKS_EXPORT)?;
    let (folders, bookmarks) = state
        .daily_store()
        .store()
        .export_bookmarks()
        .map_err(map_store_err)?;
    InProcessOutput::json(&json!({
        "revision": state.daily_store().revision(),
        "folders": folders,
        "bookmarks": bookmarks,
    }))
}
