//! Wave 3b `browser.clipboard.*` capability handlers (11 operations).

use std::time::{SystemTime, UNIX_EPOCH};

use axp_browser_proto::{
    BROWSER_CLIPBOARD_COPY, BROWSER_CLIPBOARD_COPY_HTML, BROWSER_CLIPBOARD_COPY_IMAGE,
    BROWSER_CLIPBOARD_CUT, BROWSER_CLIPBOARD_INSPECT_SELECTION, BROWSER_CLIPBOARD_PASTE,
    BROWSER_CLIPBOARD_PASTE_FILES, BROWSER_CLIPBOARD_PASTE_HTML, BROWSER_CLIPBOARD_PASTE_IMAGE,
    BROWSER_CLIPBOARD_READ, BROWSER_CLIPBOARD_READ_FORMATS,
};
use axp_browser_store::{ClipboardRecord, InteractionStateRecord};
use axp_core::Error as AxpError;
use serde_json::{Map, Value, json};

use crate::adapter::EngineAdapter;
use crate::server::provider::handlers::check_cap;
use crate::server::provider::mutation_safety::optional_bool;
use crate::server::provider::schemas::{invalid_params, optional_str};
use crate::server::state::BrowserServerState;

const CLIPBOARD_ID: &str = "current";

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

fn load_clipboard<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
) -> Result<ClipboardRecord, AxpError> {
    Ok(state
        .daily_store()
        .store()
        .get_clipboard(CLIPBOARD_ID)
        .map_err(store_err)?
        .unwrap_or(ClipboardRecord {
            id: CLIPBOARD_ID.to_string(),
            text: None,
            html: None,
            image_mime: None,
            image_bytes_len: 0,
            files: Vec::new(),
            formats: Vec::new(),
            updated_at_ms: now_ms(),
        }))
}

fn compute_formats(rec: &ClipboardRecord) -> Vec<String> {
    let mut out = Vec::new();
    if rec.text.is_some() {
        out.push("text/plain".to_string());
    }
    if rec.html.is_some() {
        out.push("text/html".to_string());
    }
    if let Some(mime) = &rec.image_mime {
        out.push(mime.clone());
    }
    if !rec.files.is_empty() {
        out.push("text/uri-list".to_string());
    }
    out
}

fn load_interaction<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    tab_id: u64,
) -> Result<InteractionStateRecord, AxpError> {
    Ok(state
        .daily_store()
        .store()
        .get_interaction_state(tab_id)
        .map_err(store_err)?
        .unwrap_or(InteractionStateRecord {
            tab_id,
            focused_target: None,
            selection_text: String::new(),
            context_menu_open: false,
            context_menu_items: Vec::new(),
            ime_active: false,
            ime_text: String::new(),
            form_values: Value::Object(Map::new()),
            updated_at_ms: now_ms(),
        }))
}

/// Dispatch a `browser.clipboard.*` capability name if matched.
pub(super) async fn dispatch_clipboard<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Option<Result<Value, AxpError>> {
    Some(match name {
        BROWSER_CLIPBOARD_COPY => handle_copy(state, params).await,
        BROWSER_CLIPBOARD_CUT => handle_cut(state, params).await,
        BROWSER_CLIPBOARD_PASTE => handle_paste(state, params).await,
        BROWSER_CLIPBOARD_READ => handle_read(state, params).await,
        BROWSER_CLIPBOARD_INSPECT_SELECTION => handle_inspect_selection(state, params).await,
        BROWSER_CLIPBOARD_COPY_HTML => handle_copy_html(state, params).await,
        BROWSER_CLIPBOARD_COPY_IMAGE => handle_copy_image(state, params).await,
        BROWSER_CLIPBOARD_PASTE_HTML => handle_paste_html(state, params).await,
        BROWSER_CLIPBOARD_PASTE_IMAGE => handle_paste_image(state, params).await,
        BROWSER_CLIPBOARD_PASTE_FILES => handle_paste_files(state, params).await,
        BROWSER_CLIPBOARD_READ_FORMATS => handle_read_formats(state, params).await,
        _ => return None,
    })
}

pub(super) async fn handle_copy<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), BROWSER_CLIPBOARD_COPY)?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let text = match optional_str(params, "text")? {
        Some(t) => t.to_string(),
        None => {
            if let Some(tab_id) = params.get("tab_id").and_then(Value::as_u64) {
                load_interaction(state, tab_id)?.selection_text
            } else {
                String::new()
            }
        }
    };
    if !dry_run {
        let mut rec = load_clipboard(state)?;
        rec.text = Some(text.clone());
        rec.formats = compute_formats(&rec);
        rec.updated_at_ms = now_ms();
        state
            .daily_store()
            .store()
            .put_clipboard(&rec)
            .map_err(store_err)?;
        state.daily_store().bump_revision();
    }
    Ok(json!({ "copied": !dry_run, "text": text, "dry_run": dry_run }))
}

pub(super) async fn handle_cut<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), BROWSER_CLIPBOARD_CUT)?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let tab_id = params.get("tab_id").and_then(Value::as_u64);
    let text = match optional_str(params, "text")? {
        Some(t) => t.to_string(),
        None => match tab_id {
            Some(id) => load_interaction(state, id)?.selection_text,
            None => String::new(),
        },
    };
    if !dry_run {
        let mut rec = load_clipboard(state)?;
        rec.text = Some(text.clone());
        rec.formats = compute_formats(&rec);
        rec.updated_at_ms = now_ms();
        state
            .daily_store()
            .store()
            .put_clipboard(&rec)
            .map_err(store_err)?;
        state.daily_store().bump_revision();
        if let Some(id) = tab_id {
            let mut inter = load_interaction(state, id)?;
            inter.selection_text.clear();
            inter.updated_at_ms = now_ms();
            state
                .daily_store()
                .store()
                .put_interaction_state(&inter)
                .map_err(store_err)?;
        }
    }
    Ok(json!({ "cut": !dry_run, "text": text, "dry_run": dry_run }))
}

pub(super) async fn handle_paste<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), BROWSER_CLIPBOARD_PASTE)?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let rec = load_clipboard(state)?;
    Ok(json!({ "pasted": !dry_run, "text": rec.text, "dry_run": dry_run }))
}

pub(super) async fn handle_read<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    _params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), BROWSER_CLIPBOARD_READ)?;
    let rec = load_clipboard(state)?;
    Ok(json!({
        "id": rec.id,
        "text": rec.text,
        "html": rec.html,
        "image_mime": rec.image_mime,
        "image_bytes_len": rec.image_bytes_len,
        "files": rec.files,
        "formats": rec.formats,
    }))
}

pub(super) async fn handle_inspect_selection<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_CLIPBOARD_INSPECT_SELECTION,
    )?;
    let tab_id = params
        .get("tab_id")
        .and_then(Value::as_u64)
        .ok_or_else(|| invalid_params("missing or invalid integer 'tab_id'"))?;
    let inter = load_interaction(state, tab_id)?;
    Ok(json!({
        "tab_id": tab_id,
        "selection_text": inter.selection_text,
        "has_selection": !inter.selection_text.is_empty(),
    }))
}

pub(super) async fn handle_copy_html<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_CLIPBOARD_COPY_HTML,
    )?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let html = optional_str(params, "html")?
        .ok_or_else(|| invalid_params("missing required string 'html'"))?;
    if !dry_run {
        let mut rec = load_clipboard(state)?;
        rec.html = Some(html.to_string());
        rec.formats = compute_formats(&rec);
        rec.updated_at_ms = now_ms();
        state
            .daily_store()
            .store()
            .put_clipboard(&rec)
            .map_err(store_err)?;
        state.daily_store().bump_revision();
    }
    Ok(json!({ "copied": !dry_run, "html": html, "dry_run": dry_run }))
}

pub(super) async fn handle_copy_image<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_CLIPBOARD_COPY_IMAGE,
    )?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let mime = optional_str(params, "mime")?.unwrap_or("image/png");
    let bytes_len =
        usize::try_from(params.get("bytes_len").and_then(Value::as_u64).unwrap_or(0)).unwrap_or(0);
    if !dry_run {
        let mut rec = load_clipboard(state)?;
        rec.image_mime = Some(mime.to_string());
        rec.image_bytes_len = bytes_len;
        rec.formats = compute_formats(&rec);
        rec.updated_at_ms = now_ms();
        state
            .daily_store()
            .store()
            .put_clipboard(&rec)
            .map_err(store_err)?;
        state.daily_store().bump_revision();
    }
    Ok(json!({
        "copied": !dry_run,
        "image_mime": mime,
        "image_bytes_len": bytes_len,
        "dry_run": dry_run,
    }))
}

pub(super) async fn handle_paste_html<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_CLIPBOARD_PASTE_HTML,
    )?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let rec = load_clipboard(state)?;
    Ok(json!({ "pasted": !dry_run, "html": rec.html, "dry_run": dry_run }))
}

pub(super) async fn handle_paste_image<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_CLIPBOARD_PASTE_IMAGE,
    )?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let rec = load_clipboard(state)?;
    Ok(json!({
        "pasted": !dry_run,
        "image_mime": rec.image_mime,
        "image_bytes_len": rec.image_bytes_len,
        "dry_run": dry_run,
    }))
}

pub(super) async fn handle_paste_files<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_CLIPBOARD_PASTE_FILES,
    )?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let rec = load_clipboard(state)?;
    Ok(json!({ "pasted": !dry_run, "files": rec.files, "dry_run": dry_run }))
}

pub(super) async fn handle_read_formats<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    _params: &Value,
) -> Result<Value, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_CLIPBOARD_READ_FORMATS,
    )?;
    let rec = load_clipboard(state)?;
    Ok(json!({ "formats": rec.formats, "count": rec.formats.len() }))
}
