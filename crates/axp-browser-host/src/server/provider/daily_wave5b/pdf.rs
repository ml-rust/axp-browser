//! Wave 5b `browser.pdf.*` capability handlers (9 operations).

use std::time::{SystemTime, UNIX_EPOCH};

use axp_browser_proto::{
    BROWSER_PDF_ANNOTATE, BROWSER_PDF_EXPORT, BROWSER_PDF_FILL_FORM, BROWSER_PDF_INFO,
    BROWSER_PDF_NAVIGATE_PAGE, BROWSER_PDF_OPEN, BROWSER_PDF_ROTATE, BROWSER_PDF_SEARCH,
    BROWSER_PDF_ZOOM,
};
use axp_browser_store::PdfDocRecord;
use axp_core::Error as AxpError;
use bytes::Bytes;
use serde_json::{Value, json};

use crate::adapter::EngineAdapter;
use crate::server::provider::handlers::check_cap;
use crate::server::provider::mutation_safety::optional_bool;
use crate::server::provider::schemas::{invalid_params, optional_str, optional_u64};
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

fn load_doc<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    id: &str,
) -> Result<PdfDocRecord, AxpError> {
    state
        .daily_store()
        .store()
        .get_pdf_doc(id)
        .map_err(store_err)?
        .ok_or_else(|| invalid_params(format!("pdf document '{id}' not found")))
}

fn save_doc<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    doc: &PdfDocRecord,
) -> Result<(), AxpError> {
    state
        .daily_store()
        .store()
        .put_pdf_doc(doc)
        .map_err(store_err)?;
    state.daily_store().bump_revision();
    Ok(())
}

fn build_pdf_bytes(doc: &PdfDocRecord) -> Vec<u8> {
    let safe_title: String = doc
        .title
        .chars()
        .filter(|c| c.is_ascii() && *c != '(' && *c != ')' && *c != '\\')
        .take(80)
        .collect();
    let count = doc.page_count.max(1);
    let header = "%PDF-1.4\n";
    let obj1 = "1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n";
    let obj2 = format!("2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count {count} >>\nendobj\n");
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

/// Dispatch all 9 `browser.pdf.*` capabilities.
pub(super) async fn dispatch_pdf<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Option<Result<Value, AxpError>> {
    match name {
        BROWSER_PDF_OPEN => Some(handle_open(state, name, params)),
        BROWSER_PDF_INFO => Some(handle_info(state, name, params)),
        BROWSER_PDF_SEARCH => Some(handle_search(state, name, params)),
        BROWSER_PDF_NAVIGATE_PAGE => Some(handle_navigate_page(state, name, params)),
        BROWSER_PDF_ZOOM => Some(handle_zoom(state, name, params)),
        BROWSER_PDF_ROTATE => Some(handle_rotate(state, name, params)),
        BROWSER_PDF_ANNOTATE => Some(handle_annotate(state, name, params)),
        BROWSER_PDF_FILL_FORM => Some(handle_fill_form(state, name, params)),
        BROWSER_PDF_EXPORT => Some(handle_export(state, name, params)),
        _ => None,
    }
}

fn handle_open<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    cap: &str,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), cap)?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let source = required_str(params, "source")?;
    let id = optional_str(params, "id")?
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| next_id("pdf"));
    let title = optional_str(params, "title")?
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| {
            source
                .rsplit('/')
                .next()
                .filter(|s| !s.is_empty())
                .unwrap_or("document.pdf")
                .to_owned()
        });
    let page_count = optional_u64(params, "page_count")?
        .map(|n| u32::try_from(n).unwrap_or(u32::MAX))
        .unwrap_or(1)
        .max(1);
    let doc = PdfDocRecord {
        id,
        source,
        title,
        page_count,
        current_page: 1,
        zoom: 1.0,
        rotation: 0,
        annotations: Vec::new(),
        form_fields: json!({}),
        updated_at_ms: now_ms(),
    };
    if !dry_run {
        save_doc(state, &doc)?;
    }
    Ok(json!({ "dry_run": dry_run, "doc": doc }))
}

fn handle_info<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    cap: &str,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), cap)?;
    if let Some(id) = optional_str(params, "id")?.filter(|s| !s.is_empty()) {
        let doc = load_doc(state, id)?;
        return Ok(json!({ "doc": doc }));
    }
    let docs = state
        .daily_store()
        .store()
        .list_pdf_docs()
        .map_err(store_err)?;
    Ok(json!({ "count": docs.len(), "docs": docs }))
}

fn handle_search<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    cap: &str,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), cap)?;
    let id = required_str(params, "id")?;
    let query = required_str(params, "query")?;
    let case_sensitive = optional_bool(params, "case_sensitive")?.unwrap_or(false);
    let doc = load_doc(state, &id)?;
    let matches_text = |text: &str| -> bool {
        if case_sensitive {
            text.contains(&query)
        } else {
            text.to_lowercase().contains(&query.to_lowercase())
        }
    };
    let mut matches = Vec::new();
    if matches_text(&doc.title) {
        matches.push(json!({ "location": "title", "snippet": doc.title }));
    }
    if matches_text(&doc.source) {
        matches.push(json!({ "location": "source", "snippet": doc.source }));
    }
    for ann in &doc.annotations {
        if let Some(text) = ann.get("text").and_then(Value::as_str)
            && matches_text(text)
        {
            let page = ann.get("page").and_then(Value::as_u64).unwrap_or(1);
            matches.push(json!({ "location": "annotation", "page": page, "snippet": text }));
        }
    }
    if let Some(fields) = doc.form_fields.as_object() {
        for (k, v) in fields {
            let s = v
                .as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| v.to_string());
            if matches_text(k) || matches_text(&s) {
                matches.push(json!({ "location": "form_field", "field": k, "snippet": s }));
            }
        }
    }
    Ok(json!({
        "id": id,
        "query": query,
        "match_count": matches.len(),
        "matches": matches,
    }))
}

fn handle_navigate_page<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    cap: &str,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), cap)?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let id = required_str(params, "id")?;
    let page = optional_u64(params, "page")?
        .ok_or_else(|| invalid_params("missing required parameter 'page'"))?;
    let mut doc = load_doc(state, &id)?;
    let max_page = u64::from(doc.page_count.max(1));
    if page < 1 || page > max_page {
        return Err(invalid_params(format!(
            "page {page} out of range 1..={max_page}"
        )));
    }
    doc.current_page = u32::try_from(page).unwrap_or(doc.page_count.max(1));
    doc.updated_at_ms = now_ms();
    if !dry_run {
        save_doc(state, &doc)?;
    }
    Ok(json!({ "dry_run": dry_run, "doc": doc }))
}

fn handle_zoom<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    cap: &str,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), cap)?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let id = required_str(params, "id")?;
    let zoom = params
        .get("zoom")
        .and_then(Value::as_f64)
        .ok_or_else(|| invalid_params("missing required numeric parameter 'zoom'"))?;
    if !zoom.is_finite() || !(0.1..=10.0).contains(&zoom) {
        return Err(invalid_params("parameter 'zoom' must be within 0.1..=10.0"));
    }
    let mut doc = load_doc(state, &id)?;
    doc.zoom = zoom;
    doc.updated_at_ms = now_ms();
    if !dry_run {
        save_doc(state, &doc)?;
    }
    Ok(json!({ "dry_run": dry_run, "doc": doc }))
}

fn handle_rotate<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    cap: &str,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), cap)?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let id = required_str(params, "id")?;
    let mut doc = load_doc(state, &id)?;
    let next_rot = if let Some(rot) = optional_u64(params, "rotation")? {
        if !rot.is_multiple_of(90) {
            return Err(invalid_params(
                "parameter 'rotation' must be a multiple of 90",
            ));
        }
        u32::try_from(rot % 360).unwrap_or(0)
    } else {
        let delta = params.get("degrees").and_then(Value::as_i64).unwrap_or(90);
        if delta % 90 != 0 {
            return Err(invalid_params(
                "parameter 'degrees' must be a multiple of 90",
            ));
        }
        let cur = i64::from(doc.rotation);
        let normalized = (cur + delta).rem_euclid(360);
        u32::try_from(normalized).unwrap_or(0)
    };
    doc.rotation = next_rot;
    doc.updated_at_ms = now_ms();
    if !dry_run {
        save_doc(state, &doc)?;
    }
    Ok(json!({ "dry_run": dry_run, "doc": doc }))
}

fn handle_annotate<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    cap: &str,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), cap)?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let id = required_str(params, "id")?;
    let text = required_str(params, "text")?;
    let mut doc = load_doc(state, &id)?;
    let page = optional_u64(params, "page")?
        .map(|n| u32::try_from(n).unwrap_or(doc.current_page))
        .unwrap_or(doc.current_page);
    let kind = optional_str(params, "kind")?.unwrap_or("note");
    let color = optional_str(params, "color")?.unwrap_or("yellow");
    let annotation = json!({
        "id": next_id("ann"),
        "page": page,
        "kind": kind,
        "text": text,
        "color": color,
        "created_at_ms": now_ms(),
    });
    doc.annotations.push(annotation.clone());
    doc.updated_at_ms = now_ms();
    if !dry_run {
        save_doc(state, &doc)?;
    }
    Ok(json!({ "dry_run": dry_run, "annotation": annotation, "doc": doc }))
}

fn handle_fill_form<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    cap: &str,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), cap)?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let id = required_str(params, "id")?;
    let incoming = params
        .get("fields")
        .and_then(Value::as_object)
        .ok_or_else(|| invalid_params("missing required object parameter 'fields'"))?;
    let mut doc = load_doc(state, &id)?;
    if !doc.form_fields.is_object() {
        doc.form_fields = json!({});
    }
    let mut updated_keys = Vec::with_capacity(incoming.len());
    if let Some(target) = doc.form_fields.as_object_mut() {
        for (k, v) in incoming {
            target.insert(k.clone(), v.clone());
            updated_keys.push(k.clone());
        }
    }
    doc.updated_at_ms = now_ms();
    if !dry_run {
        save_doc(state, &doc)?;
    }
    Ok(json!({
        "dry_run": dry_run,
        "updated_keys": updated_keys,
        "doc": doc,
    }))
}

fn handle_export<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    cap: &str,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), cap)?;
    let id = required_str(params, "id")?;
    let doc = load_doc(state, &id)?;
    let filename = optional_str(params, "filename")?
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| format!("export-{id}.pdf"));
    let pdf_bytes = build_pdf_bytes(&doc);
    let meta = state
        .artifact_store()
        .put_with_filename("application/pdf", Some(filename), Bytes::from(pdf_bytes))
        .map_err(store_err)?;
    let artifact_uri = format!("artifact://{}", meta.id);
    Ok(json!({
        "doc": doc,
        "artifact": {
            "artifact_id": meta.id,
            "media_type": meta.media_type,
            "byte_len": meta.byte_len,
            "filename": meta.filename,
        },
        "artifact_uri": artifact_uri,
    }))
}
