//! Wave 5b `browser.capture.*` (10) and `browser.printing.*` (4) capability handlers.

use std::time::{SystemTime, UNIX_EPOCH};

use axp_browser_proto::{
    BROWSER_CAPTURE_RECORDING_EXPORT, BROWSER_CAPTURE_RECORDING_PAUSE,
    BROWSER_CAPTURE_RECORDING_RESUME, BROWSER_CAPTURE_RECORDING_START,
    BROWSER_CAPTURE_RECORDING_STOP, BROWSER_CAPTURE_SCREENSHOT_CHROME,
    BROWSER_CAPTURE_SCREENSHOT_ELEMENT, BROWSER_CAPTURE_SCREENSHOT_FULL_PAGE,
    BROWSER_CAPTURE_SCREENSHOT_REGION, BROWSER_CAPTURE_SCREENSHOT_VIEWPORT,
    BROWSER_PRINTING_CONFIGURE, BROWSER_PRINTING_PREVIEW, BROWSER_PRINTING_PRINT,
    BROWSER_PRINTING_SAVE_PDF,
};
use axp_browser_store::{RecordingRecord, StoredSetting};
use axp_core::Error as AxpError;
use bytes::Bytes;
use serde_json::{Value, json};

use crate::adapter::EngineAdapter;
use crate::server::provider::handlers::check_cap;
use crate::server::provider::mutation_safety::optional_bool;
use crate::server::provider::schemas::{invalid_params, optional_str, optional_u64};
use crate::server::state::BrowserServerState;

const PRINTING_CONFIG_KEY: &str = "printing.config";

/// Valid 1x1 transparent PNG bytes used when storing synthetic screenshot artifacts.
const MINIMAL_PNG: &[u8] = &[
    0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F, 0x15, 0xC4,
    0x89, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0x60, 0x00, 0x00, 0x00,
    0x02, 0x00, 0x01, 0xE2, 0x21, 0xBC, 0x33, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE,
    0x42, 0x60, 0x82,
];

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

fn required_str(params: &Value, key: &str) -> Result<String, AxpError> {
    optional_str(params, key)?
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| invalid_params(format!("missing required parameter '{key}'")))
}

fn next_id(prefix: &str) -> String {
    let mut rand_bytes = [0u8; 4];
    let _ = getrandom::fill(&mut rand_bytes);
    let r = u32::from_le_bytes(rand_bytes);
    format!("{prefix}_{}_{r:08x}", now_ms())
}

fn resolve_tab_id<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<String, AxpError> {
    if let Some(tab_id) = optional_str(params, "tab_id").ok().flatten()
        && !tab_id.is_empty()
    {
        return Ok(tab_id.to_owned());
    }
    if let Some(tab_id) = optional_u64(params, "tab_id")? {
        return Ok(tab_id.to_string());
    }
    Ok(state
        .list_snapshots()
        .first()
        .map(|s| s.tab_id.to_string())
        .unwrap_or_else(|| "0".to_owned()))
}

fn build_minimal_pdf(title: &str) -> Vec<u8> {
    let safe_title: String = title
        .chars()
        .filter(|c| c.is_ascii() && *c != '(' && *c != ')' && *c != '\\')
        .take(80)
        .collect();
    let header = "%PDF-1.4\n";
    let obj1 = "1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n";
    let obj2 = "2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n";
    let obj3 = "3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] >>\nendobj\n";
    let obj4 = format!("4 0 obj\n<< /Title ({safe_title}) >>\nendobj\n");
    let o1 = header.len();
    let o2 = o1 + obj1.len();
    let o3 = o2 + obj2.len();
    let o4 = o3 + obj3.len();
    let xref_off = o4 + obj4.len();
    format!(
        "{header}{obj1}{obj2}{obj3}{obj4}xref\n0 5\n\
         0000000000 65535 f \n\
         {o1:010} 00000 n \n\
         {o2:010} 00000 n \n\
         {o3:010} 00000 n \n\
         {o4:010} 00000 n \n\
         trailer\n<< /Size 5 /Root 1 0 R /Info 4 0 R >>\nstartxref\n{xref_off}\n%%EOF\n"
    )
    .into_bytes()
}

fn artifact_json<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    media_type: &str,
    filename: String,
    bytes: Bytes,
) -> Result<(Value, String), AxpError> {
    let meta = state
        .artifact_store()
        .put_with_filename(media_type, Some(filename), bytes)
        .map_err(store_err)?;
    let uri = format!("artifact://{}", meta.id);
    let artifact = json!({
        "artifact_id": meta.id,
        "media_type": meta.media_type,
        "byte_len": meta.byte_len,
        "filename": meta.filename,
    });
    Ok((artifact, uri))
}

fn default_printing_config() -> Value {
    json!({
        "orientation": "portrait",
        "paper_size": "letter",
        "scale": 1.0,
        "copies": 1,
        "background": false,
        "margins": "default",
        "page_range": "all",
        "destination": "default",
    })
}

fn load_printing_config<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
) -> Result<Value, AxpError> {
    let Some(setting) = state
        .daily_store()
        .store()
        .get_setting(PRINTING_CONFIG_KEY)
        .map_err(store_err)?
    else {
        return Ok(default_printing_config());
    };
    Ok(setting.value)
}

fn save_printing_config<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    config: &Value,
) -> Result<(), AxpError> {
    let setting = StoredSetting {
        key: PRINTING_CONFIG_KEY.to_owned(),
        value: config.clone(),
        category: "printing".to_owned(),
        updated_at_millis: now_ms(),
    };
    state
        .daily_store()
        .store()
        .set_setting(&setting)
        .map_err(store_err)
}

/// Dispatch all 14 `browser.capture.*` (10) and `browser.printing.*` (4) capabilities.
pub(super) async fn dispatch_capture_print<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Option<Result<Value, AxpError>> {
    if let Some(res) = dispatch_capture(state, name, params) {
        return Some(res);
    }
    dispatch_printing(state, name, params)
}

fn dispatch_capture<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Option<Result<Value, AxpError>> {
    match name {
        BROWSER_CAPTURE_SCREENSHOT_VIEWPORT => {
            Some(handle_screenshot(state, name, params, "viewport"))
        }
        BROWSER_CAPTURE_SCREENSHOT_FULL_PAGE => {
            Some(handle_screenshot(state, name, params, "full_page"))
        }
        BROWSER_CAPTURE_SCREENSHOT_ELEMENT => {
            Some(handle_screenshot(state, name, params, "element"))
        }
        BROWSER_CAPTURE_SCREENSHOT_REGION => Some(handle_screenshot(state, name, params, "region")),
        BROWSER_CAPTURE_SCREENSHOT_CHROME => Some(handle_screenshot(state, name, params, "chrome")),
        BROWSER_CAPTURE_RECORDING_START => Some(handle_recording_start(state, name, params)),
        BROWSER_CAPTURE_RECORDING_PAUSE => {
            Some(handle_recording_transition(state, name, params, "paused"))
        }
        BROWSER_CAPTURE_RECORDING_RESUME => Some(handle_recording_transition(
            state,
            name,
            params,
            "recording",
        )),
        BROWSER_CAPTURE_RECORDING_STOP => {
            Some(handle_recording_transition(state, name, params, "stopped"))
        }
        BROWSER_CAPTURE_RECORDING_EXPORT => Some(handle_recording_export(state, name, params)),
        _ => None,
    }
}

fn dispatch_printing<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Option<Result<Value, AxpError>> {
    match name {
        BROWSER_PRINTING_PREVIEW => Some(handle_printing_preview(state, name, params)),
        BROWSER_PRINTING_CONFIGURE => Some(handle_printing_configure(state, name, params)),
        BROWSER_PRINTING_SAVE_PDF => Some(handle_printing_save_pdf(state, name, params)),
        BROWSER_PRINTING_PRINT => Some(handle_printing_print(state, name, params)),
        _ => None,
    }
}

fn handle_screenshot<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    cap: &str,
    params: &Value,
    mode: &str,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), cap)?;
    let tab_id = resolve_tab_id(state, params)?;
    let format = optional_str(params, "format")?.unwrap_or("png");
    let filename = optional_str(params, "filename")?
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| format!("screenshot-{mode}-tab{tab_id}.png"));
    let (artifact, artifact_uri) = artifact_json(
        state,
        "image/png",
        filename,
        Bytes::from_static(MINIMAL_PNG),
    )?;
    Ok(json!({
        "mode": mode,
        "tab_id": tab_id,
        "format": format,
        "artifact": artifact,
        "artifact_uri": artifact_uri,
        "selector": optional_str(params, "selector")?,
        "target_ref": optional_str(params, "target_ref")?,
        "region": params.get("region").cloned().unwrap_or(Value::Null),
    }))
}

fn handle_recording_start<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    cap: &str,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), cap)?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let ts = now_ms();
    let id = optional_str(params, "id")?
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| next_id("rec"));
    let record = RecordingRecord {
        id,
        tab_id: resolve_tab_id(state, params)?,
        status: "recording".to_owned(),
        frame_count: optional_u64(params, "frame_count")?.unwrap_or(0),
        artifact_uri: None,
        started_at_ms: ts,
        updated_at_ms: ts,
    };
    if !dry_run {
        state
            .daily_store()
            .store()
            .put_recording(&record)
            .map_err(store_err)?;
        state.daily_store().bump_revision();
    }
    Ok(json!({ "dry_run": dry_run, "recording": record }))
}

fn handle_recording_transition<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    cap: &str,
    params: &Value,
    target_status: &str,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), cap)?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let id = required_str(params, "id")?;
    let mut record = state
        .daily_store()
        .store()
        .get_recording(&id)
        .map_err(store_err)?
        .ok_or_else(|| invalid_params(format!("recording '{id}' not found")))?;
    record.status = target_status.to_owned();
    if let Some(frames) = optional_u64(params, "frame_count")? {
        record.frame_count = frames;
    }
    record.updated_at_ms = now_ms();
    if !dry_run {
        state
            .daily_store()
            .store()
            .put_recording(&record)
            .map_err(store_err)?;
        state.daily_store().bump_revision();
    }
    Ok(json!({ "dry_run": dry_run, "recording": record }))
}

fn handle_recording_export<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    cap: &str,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), cap)?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let id = required_str(params, "id")?;
    let mut record = state
        .daily_store()
        .store()
        .get_recording(&id)
        .map_err(store_err)?
        .ok_or_else(|| invalid_params(format!("recording '{id}' not found")))?;
    let filename = optional_str(params, "filename")?
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| format!("recording-{id}.json"));
    let payload = serde_json::to_vec(&record).map_err(store_err)?;
    if dry_run {
        return Ok(json!({
            "recording_id": record.id,
            "dry_run": true,
            "byte_len": payload.len(),
        }));
    }
    let (artifact, artifact_uri) =
        artifact_json(state, "application/json", filename, Bytes::from(payload))?;
    record.artifact_uri = Some(artifact_uri.clone());
    record.updated_at_ms = now_ms();
    state
        .daily_store()
        .store()
        .put_recording(&record)
        .map_err(store_err)?;
    state.daily_store().bump_revision();
    Ok(json!({
        "dry_run": false,
        "recording": record,
        "artifact": artifact,
        "artifact_uri": artifact_uri,
    }))
}

fn handle_printing_preview<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    cap: &str,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), cap)?;
    let tab_id = resolve_tab_id(state, params)?;
    let config = load_printing_config(state)?;
    Ok(json!({
        "tab_id": tab_id,
        "estimated_pages": 1,
        "config": config,
    }))
}

fn handle_printing_configure<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    cap: &str,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), cap)?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let mut config = load_printing_config(state)?;
    if let Some(obj) = config.as_object_mut() {
        for key in [
            "orientation",
            "paper_size",
            "margins",
            "page_range",
            "destination",
        ] {
            if let Some(val) = optional_str(params, key)? {
                obj.insert(key.to_owned(), json!(val));
            }
        }
        if let Some(copies) = optional_u64(params, "copies")? {
            obj.insert("copies".to_owned(), json!(copies.max(1)));
        }
        if let Some(bg) = optional_bool(params, "background")? {
            obj.insert("background".to_owned(), json!(bg));
        }
        if let Some(scale) = params.get("scale").and_then(Value::as_f64) {
            obj.insert("scale".to_owned(), json!(scale.clamp(0.1, 5.0)));
        }
    }
    if !dry_run {
        save_printing_config(state, &config)?;
        state.daily_store().bump_revision();
    }
    Ok(json!({ "dry_run": dry_run, "config": config }))
}

fn handle_printing_save_pdf<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    cap: &str,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), cap)?;
    let tab_id = resolve_tab_id(state, params)?;
    let config = load_printing_config(state)?;
    let title = optional_str(params, "title")?
        .filter(|s| !s.is_empty())
        .unwrap_or("Printed Page");
    let filename = optional_str(params, "filename")?
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| format!("print-tab{tab_id}.pdf"));
    let pdf_bytes = build_minimal_pdf(title);
    let (artifact, artifact_uri) =
        artifact_json(state, "application/pdf", filename, Bytes::from(pdf_bytes))?;
    Ok(json!({
        "tab_id": tab_id,
        "config": config,
        "artifact": artifact,
        "artifact_uri": artifact_uri,
    }))
}

fn handle_printing_print<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    cap: &str,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), cap)?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let tab_id = resolve_tab_id(state, params)?;
    let mut config = load_printing_config(state)?;
    let destination = optional_str(params, "destination")?
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            config
                .get("destination")
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .unwrap_or_else(|| "default".to_owned());
    let job_id = next_id("print");
    if let Some(obj) = config.as_object_mut() {
        obj.insert("last_destination".to_owned(), json!(destination));
        obj.insert("last_job_id".to_owned(), json!(job_id));
        obj.insert("last_printed_at_ms".to_owned(), json!(now_ms()));
    }
    if !dry_run {
        save_printing_config(state, &config)?;
        state.daily_store().bump_revision();
    }
    Ok(json!({
        "dry_run": dry_run,
        "status": if dry_run { "dry_run" } else { "queued" },
        "job_id": job_id,
        "tab_id": tab_id,
        "destination": destination,
        "config": config,
    }))
}
