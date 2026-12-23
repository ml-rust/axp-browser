//! Wave 4a `browser.page_actions.*` capability handlers (26 operations).

use std::time::{SystemTime, UNIX_EPOCH};

use axp_browser_proto::{
    BROWSER_PAGE_ACTIONS_COPY_IMAGE_URL, BROWSER_PAGE_ACTIONS_COPY_LINK_TO_HIGHLIGHT,
    BROWSER_PAGE_ACTIONS_GENERATE_QR_CODE, BROWSER_PAGE_ACTIONS_OPEN_IMAGE_NEW_TAB,
    BROWSER_PAGE_ACTIONS_OPEN_LINK_INCOGNITO, BROWSER_PAGE_ACTIONS_OPEN_LINK_NEW_TAB,
    BROWSER_PAGE_ACTIONS_OPEN_LINK_NEW_WINDOW, BROWSER_PAGE_ACTIONS_OPEN_VIDEO_NEW_TAB,
    BROWSER_PAGE_ACTIONS_READING_LIST_ADD, BROWSER_PAGE_ACTIONS_READING_LIST_LIST,
    BROWSER_PAGE_ACTIONS_READING_LIST_MARK_READ, BROWSER_PAGE_ACTIONS_READING_LIST_REMOVE,
    BROWSER_PAGE_ACTIONS_SAVE_AUDIO_AS, BROWSER_PAGE_ACTIONS_SAVE_IMAGE_AS,
    BROWSER_PAGE_ACTIONS_SAVE_PAGE_HTML, BROWSER_PAGE_ACTIONS_SAVE_PAGE_MHTML,
    BROWSER_PAGE_ACTIONS_SAVE_PAGE_SINGLE_FILE, BROWSER_PAGE_ACTIONS_SAVE_VIDEO_AS,
    BROWSER_PAGE_ACTIONS_SEND_TAB_TO_DEVICE, BROWSER_PAGE_ACTIONS_SHARE_PAGE,
    BROWSER_PAGE_ACTIONS_TRANSLATE_ALWAYS_SITE, BROWSER_PAGE_ACTIONS_TRANSLATE_DETECT,
    BROWSER_PAGE_ACTIONS_TRANSLATE_NEVER_SITE, BROWSER_PAGE_ACTIONS_TRANSLATE_PAGE,
    BROWSER_PAGE_ACTIONS_TRANSLATE_REVERT, BROWSER_PAGE_ACTIONS_VIEW_SOURCE,
};
use axp_browser_store::{ClipboardRecord, DownloadRecord, ReadingListRecord, StoredSetting};
use axp_core::Error as AxpError;
use serde_json::{Value, json};

use crate::adapter::EngineAdapter;
use crate::server::provider::handlers::check_cap;
use crate::server::provider::mutation_safety::optional_bool;
use crate::server::provider::schemas::{invalid_params, optional_str};
use crate::server::state::BrowserServerState;

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

fn store_err(err: impl std::fmt::Display) -> AxpError {
    AxpError::ExecutionFailed {
        reason: err.to_string(),
    }
}

fn tab_id_param(params: &Value) -> Result<String, AxpError> {
    if let Some(s) = optional_str(params, "tab_id")? {
        return Ok(s.to_owned());
    }
    if let Some(v) = params.get("tab_id").and_then(Value::as_u64) {
        return Ok(v.to_string());
    }
    Ok("default".to_string())
}

fn require_str(params: &Value, key: &str) -> Result<String, AxpError> {
    optional_str(params, key)?
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| invalid_params(format!("missing required string parameter '{key}'")))
}

/// Dispatch all 26 `browser.page_actions.*` capabilities.
pub(super) async fn dispatch_page_actions<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Option<Result<Value, AxpError>> {
    if let Some(res) = dispatch_page_save_reading(state, name, params) {
        return Some(res);
    }
    dispatch_page_share_links(state, name, params)
}

fn dispatch_page_save_reading<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Option<Result<Value, AxpError>> {
    match name {
        BROWSER_PAGE_ACTIONS_VIEW_SOURCE => Some(handle_view_source(state, name, params)),
        BROWSER_PAGE_ACTIONS_SAVE_PAGE_HTML => Some(handle_save_download(
            state,
            name,
            params,
            "html",
            "text/html",
        )),
        BROWSER_PAGE_ACTIONS_SAVE_PAGE_MHTML => Some(handle_save_download(
            state,
            name,
            params,
            "mhtml",
            "multipart/related",
        )),
        BROWSER_PAGE_ACTIONS_SAVE_PAGE_SINGLE_FILE => Some(handle_save_download(
            state,
            name,
            params,
            "single_file",
            "text/html",
        )),
        BROWSER_PAGE_ACTIONS_READING_LIST_ADD => Some(handle_reading_list_add(state, name, params)),
        BROWSER_PAGE_ACTIONS_READING_LIST_LIST => Some(handle_reading_list_list(state, name)),
        BROWSER_PAGE_ACTIONS_READING_LIST_MARK_READ => {
            Some(handle_reading_list_mark_read(state, name, params))
        }
        BROWSER_PAGE_ACTIONS_READING_LIST_REMOVE => {
            Some(handle_reading_list_remove(state, name, params))
        }
        BROWSER_PAGE_ACTIONS_TRANSLATE_DETECT => Some(handle_translate_detect(state, name, params)),
        BROWSER_PAGE_ACTIONS_TRANSLATE_PAGE => Some(handle_translate_page(state, name, params)),
        BROWSER_PAGE_ACTIONS_TRANSLATE_REVERT => Some(handle_translate_revert(state, name, params)),
        BROWSER_PAGE_ACTIONS_TRANSLATE_ALWAYS_SITE => {
            Some(handle_translate_policy(state, name, params, "always"))
        }
        BROWSER_PAGE_ACTIONS_TRANSLATE_NEVER_SITE => {
            Some(handle_translate_policy(state, name, params, "never"))
        }
        _ => None,
    }
}

fn dispatch_page_share_links<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Option<Result<Value, AxpError>> {
    match name {
        BROWSER_PAGE_ACTIONS_COPY_LINK_TO_HIGHLIGHT => {
            Some(handle_copy_link_highlight(state, name, params))
        }
        BROWSER_PAGE_ACTIONS_SHARE_PAGE => Some(handle_share_page(state, name, params)),
        BROWSER_PAGE_ACTIONS_GENERATE_QR_CODE => Some(handle_generate_qr(state, name, params)),
        BROWSER_PAGE_ACTIONS_SEND_TAB_TO_DEVICE => Some(handle_send_tab(state, name, params)),
        BROWSER_PAGE_ACTIONS_OPEN_LINK_NEW_TAB => {
            Some(handle_open_link(state, name, params, "new_tab"))
        }
        BROWSER_PAGE_ACTIONS_OPEN_LINK_NEW_WINDOW => {
            Some(handle_open_link(state, name, params, "new_window"))
        }
        BROWSER_PAGE_ACTIONS_OPEN_LINK_INCOGNITO => {
            Some(handle_open_link(state, name, params, "incognito"))
        }
        BROWSER_PAGE_ACTIONS_OPEN_IMAGE_NEW_TAB => {
            Some(handle_open_link(state, name, params, "image_new_tab"))
        }
        BROWSER_PAGE_ACTIONS_OPEN_VIDEO_NEW_TAB => {
            Some(handle_open_link(state, name, params, "video_new_tab"))
        }
        BROWSER_PAGE_ACTIONS_SAVE_IMAGE_AS => Some(handle_save_download(
            state,
            name,
            params,
            "image",
            "image/png",
        )),
        BROWSER_PAGE_ACTIONS_SAVE_AUDIO_AS => Some(handle_save_download(
            state,
            name,
            params,
            "audio",
            "audio/mpeg",
        )),
        BROWSER_PAGE_ACTIONS_SAVE_VIDEO_AS => Some(handle_save_download(
            state,
            name,
            params,
            "video",
            "video/mp4",
        )),
        BROWSER_PAGE_ACTIONS_COPY_IMAGE_URL => Some(handle_copy_image_url(state, name, params)),
        _ => None,
    }
}

fn handle_view_source<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), name)?;
    let tab_id = tab_id_param(params)?;
    let url = optional_str(params, "url")?.unwrap_or_default();
    let source_url = format!("view-source:{url}");
    Ok(json!({ "tab_id": tab_id, "url": url, "source_url": source_url }))
}

fn handle_save_download<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
    format: &str,
    mime_type: &str,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), name)?;
    let url = optional_str(params, "url")?.unwrap_or_default();
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let ts = now_ms();
    let id = format!("dl-{format}-{ts}");
    let save_path = optional_str(params, "path")?
        .map(str::to_owned)
        .unwrap_or_else(|| {
            std::env::temp_dir()
                .join(format!("{id}.{format}"))
                .to_string_lossy()
                .into_owned()
        });
    let filename = save_path
        .rsplit('/')
        .next()
        .unwrap_or(save_path.as_str())
        .to_string();
    let record = DownloadRecord {
        id: id.clone(),
        url: url.to_owned(),
        filename,
        save_path: save_path.clone(),
        mime_type: mime_type.to_string(),
        status: "queued".to_owned(),
        bytes_received: 0,
        total_bytes: None,
        sha256: None,
        referrer: None,
        dangerous: false,
        dangerous_decision: None,
        created_at_ms: ts,
        updated_at_ms: ts,
    };
    if !dry_run {
        state
            .daily_store()
            .store()
            .put_download(&record)
            .map_err(store_err)?;
        state.daily_store().bump_revision();
    }
    Ok(json!({ "id": id, "format": format, "path": save_path, "dry_run": dry_run }))
}

fn handle_reading_list_add<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), name)?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let ts = now_ms();
    let id = optional_str(params, "id")?
        .map(str::to_owned)
        .unwrap_or_else(|| format!("rl-{ts}"));
    let url = optional_str(params, "url")?.unwrap_or_default().to_owned();
    let title = optional_str(params, "title")?
        .map(str::to_owned)
        .unwrap_or_else(|| url.clone());
    let rec = ReadingListRecord {
        id,
        url,
        title,
        read: false,
        added_at_ms: ts,
        updated_at_ms: ts,
    };
    if !dry_run {
        state
            .daily_store()
            .store()
            .put_reading_list_item(&rec)
            .map_err(store_err)?;
        state.daily_store().bump_revision();
    }
    Ok(json!({ "item": rec, "dry_run": dry_run }))
}

fn handle_reading_list_list<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), name)?;
    let items = state
        .daily_store()
        .store()
        .list_reading_list()
        .map_err(store_err)?;
    Ok(json!({ "items": items, "count": items.len() }))
}

fn handle_reading_list_mark_read<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), name)?;
    let id = require_str(params, "id")?;
    let read = optional_bool(params, "read")?.unwrap_or(true);
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let mut rec = state
        .daily_store()
        .store()
        .get_reading_list_item(&id)
        .map_err(store_err)?
        .ok_or_else(|| invalid_params(format!("reading list item '{id}' not found")))?;
    rec.read = read;
    rec.updated_at_ms = now_ms();
    if !dry_run {
        state
            .daily_store()
            .store()
            .put_reading_list_item(&rec)
            .map_err(store_err)?;
        state.daily_store().bump_revision();
    }
    Ok(json!({ "id": id, "read": read, "dry_run": dry_run }))
}

fn handle_reading_list_remove<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), name)?;
    let id = require_str(params, "id")?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let removed = if dry_run {
        state
            .daily_store()
            .store()
            .get_reading_list_item(&id)
            .map_err(store_err)?
            .is_some()
    } else {
        let did_remove = state
            .daily_store()
            .store()
            .delete_reading_list_item(&id)
            .map_err(store_err)?;
        if did_remove {
            state.daily_store().bump_revision();
        }
        did_remove
    };
    Ok(json!({ "id": id, "removed": removed, "dry_run": dry_run }))
}

fn handle_translate_detect<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), name)?;
    let tab_id = tab_id_param(params)?;
    Ok(json!({ "tab_id": tab_id, "language": "en" }))
}

fn handle_translate_page<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), name)?;
    let tab_id = tab_id_param(params)?;
    let target_lang = optional_str(params, "target_lang")?
        .map(str::to_owned)
        .unwrap_or_else(|| "en".to_string());
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    if !dry_run {
        let setting = StoredSetting {
            key: format!("translate.tab.{tab_id}"),
            value: json!(target_lang),
            category: "translate".to_owned(),
            updated_at_millis: now_ms(),
        };
        state
            .daily_store()
            .store()
            .set_setting(&setting)
            .map_err(store_err)?;
        state.daily_store().bump_revision();
    }
    Ok(json!({ "tab_id": tab_id, "target_lang": target_lang, "dry_run": dry_run }))
}

fn handle_translate_revert<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), name)?;
    let tab_id = tab_id_param(params)?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    if !dry_run {
        let setting = StoredSetting {
            key: format!("translate.tab.{tab_id}"),
            value: Value::Null,
            category: "translate".to_owned(),
            updated_at_millis: now_ms(),
        };
        state
            .daily_store()
            .store()
            .set_setting(&setting)
            .map_err(store_err)?;
        state.daily_store().bump_revision();
    }
    Ok(json!({ "tab_id": tab_id, "reverted": true, "dry_run": dry_run }))
}

fn handle_translate_policy<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
    policy: &str,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), name)?;
    let tab_id = tab_id_param(params)?;
    let origin = optional_str(params, "origin")?.unwrap_or_default();
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    if !dry_run {
        let setting = StoredSetting {
            key: format!("translate.policy.{origin}"),
            value: json!(policy),
            category: "translate".to_owned(),
            updated_at_millis: now_ms(),
        };
        state
            .daily_store()
            .store()
            .set_setting(&setting)
            .map_err(store_err)?;
        state.daily_store().bump_revision();
    }
    Ok(json!({ "tab_id": tab_id, "origin": origin, "policy": policy, "dry_run": dry_run }))
}

fn handle_copy_link_highlight<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), name)?;
    let url = optional_str(params, "url")?.unwrap_or_default();
    let text = optional_str(params, "text")?.unwrap_or_default();
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let link = format!("{url}#:~:text={text}");
    if !dry_run {
        let record = ClipboardRecord {
            id: "default".to_owned(),
            text: Some(link.clone()),
            html: None,
            image_mime: None,
            image_bytes_len: 0,
            files: Vec::new(),
            formats: vec!["text/plain".to_owned()],
            updated_at_ms: now_ms(),
        };
        state
            .daily_store()
            .store()
            .put_clipboard(&record)
            .map_err(store_err)?;
        state.daily_store().bump_revision();
    }
    Ok(json!({ "url": link, "copied": !dry_run, "dry_run": dry_run }))
}

fn handle_share_page<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), name)?;
    let url = optional_str(params, "url")?.unwrap_or_default();
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    if !dry_run {
        state.daily_store().bump_revision();
    }
    Ok(json!({ "url": url, "shared": !dry_run, "dry_run": dry_run }))
}

fn handle_generate_qr<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), name)?;
    let url = optional_str(params, "url")?.unwrap_or_default();
    Ok(json!({ "url": url, "format": "svg" }))
}

fn handle_send_tab<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), name)?;
    let url = optional_str(params, "url")?.unwrap_or_default();
    let device_id = optional_str(params, "device_id")?.unwrap_or_default();
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    if !dry_run {
        state.daily_store().bump_revision();
    }
    Ok(json!({ "url": url, "device_id": device_id, "sent": !dry_run, "dry_run": dry_run }))
}

fn handle_open_link<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
    target: &str,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), name)?;
    let url = optional_str(params, "url")?.unwrap_or_default();
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    if !dry_run {
        state.daily_store().bump_revision();
    }
    Ok(json!({ "url": url, "target": target, "opened": !dry_run, "dry_run": dry_run }))
}

fn handle_copy_image_url<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), name)?;
    let url = optional_str(params, "url")?.unwrap_or_default();
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    if !dry_run {
        let record = ClipboardRecord {
            id: "default".to_owned(),
            text: Some(url.to_owned()),
            html: None,
            image_mime: None,
            image_bytes_len: 0,
            files: Vec::new(),
            formats: vec!["text/plain".to_owned()],
            updated_at_ms: now_ms(),
        };
        state
            .daily_store()
            .store()
            .put_clipboard(&record)
            .map_err(store_err)?;
        state.daily_store().bump_revision();
    }
    Ok(json!({ "url": url, "copied": !dry_run, "dry_run": dry_run }))
}
