//! Script-slot tracking and OOPIF attachment helpers for [`super::subresource_ingest`].

use url::Url;

use super::frame_state::{FrameState, normalized_origin};

/// Resolve `raw` against `base_url` if possible, falling back to `raw`.
pub(super) fn resolve_url_against_base(base_url: &str, raw: &str) -> String {
    let trimmed = raw.trim();
    if Url::parse(trimmed).is_ok() {
        return trimmed.to_owned();
    }
    Url::parse(base_url)
        .ok()
        .and_then(|base| base.join(trimmed).ok())
        .map_or_else(|| trimmed.to_owned(), |u| u.to_string())
}

/// Mark all connected `<script src=...>` slots matching `raw_url` as executed.
/// Returns `(already_executed, current_script_slot)` where `current_script_slot`
/// is the first newly-executed matching slot.
pub(super) fn mark_script_slots_executed(
    frame: &mut FrameState,
    raw_url: &str,
) -> (bool, Option<(u32, u32)>) {
    let resolved = resolve_url_against_base(&frame.url, raw_url);
    let matching_slots: Vec<(u32, u32)> = frame
        .dom
        .iter_slots()
        .filter_map(|slot| {
            if !slot.tag().is_some_and(|t| t.eq_ignore_ascii_case("script"))
                || !frame.dom.is_connected(slot.slot_index)
            {
                return None;
            }
            let src = slot.attr("src")?.trim();
            let slot_resolved = resolve_url_against_base(&frame.url, src);
            (slot_resolved == resolved || src == raw_url)
                .then_some((slot.slot_index, slot.generation))
        })
        .collect();
    if matching_slots.is_empty() {
        return (false, None);
    }
    let mut first_new = None;
    for pair in matching_slots {
        if frame.executed_script_slots.insert(pair) && first_new.is_none() {
            first_new = Some(pair);
        }
    }
    (first_new.is_none(), first_new)
}

/// Apply Fetch ORB, `nosniff`, and ES module MIME checks before executing a script response.
pub(super) fn should_block_script_response(
    doc_url: &str,
    url_opt: Option<&str>,
    headers: &[(String, String)],
    body: &str,
    is_module: bool,
) -> bool {
    let mime = extract_mime_essence(headers);
    if is_module {
        return match mime.as_deref() {
            Some(essence) => !is_js_mime_essence(essence),
            None => has_nosniff_header(headers),
        };
    }
    let Some(raw_url) = url_opt else {
        return false;
    };
    if !is_cross_origin(doc_url, raw_url) {
        return false;
    }
    let Some(essence) = mime.as_deref() else {
        return false;
    };
    let is_json =
        essence == "application/json" || essence == "text/json" || essence.ends_with("+json");
    let is_html = essence == "text/html";
    let is_xml = essence == "text/xml" || essence == "application/xml" || essence.ends_with("+xml");
    if !(is_json || is_html || is_xml) {
        return false;
    }
    if has_nosniff_header(headers) {
        return true;
    }
    let trimmed = body.trim_start();
    if is_json && (trimmed.starts_with('{') || trimmed.starts_with('[')) {
        return true;
    }
    (is_html || is_xml) && trimmed.starts_with('<')
}

fn is_cross_origin(doc_url: &str, script_url: &str) -> bool {
    let resolved = resolve_url_against_base(doc_url, script_url);
    let (Ok(doc), Ok(script)) = (Url::parse(doc_url), Url::parse(&resolved)) else {
        return false;
    };
    (doc.scheme(), doc.host_str(), doc.port_or_known_default())
        != (
            script.scheme(),
            script.host_str(),
            script.port_or_known_default(),
        )
}

fn extract_mime_essence(headers: &[(String, String)]) -> Option<String> {
    let raw = headers
        .iter()
        .find_map(|(k, v)| k.eq_ignore_ascii_case("content-type").then_some(v.as_str()))?;
    let essence = raw.split(';').next()?.trim().to_ascii_lowercase();
    (!essence.is_empty()).then_some(essence)
}

fn has_nosniff_header(headers: &[(String, String)]) -> bool {
    headers.iter().any(|(k, v)| {
        k.eq_ignore_ascii_case("x-content-type-options") && v.trim().eq_ignore_ascii_case("nosniff")
    })
}

fn is_js_mime_essence(mime: &str) -> bool {
    matches!(
        mime,
        "text/javascript"
            | "application/javascript"
            | "application/ecmascript"
            | "text/ecmascript"
            | "application/x-javascript"
            | "text/x-javascript"
            | "application/x-ecmascript"
            | "text/x-ecmascript"
            | "text/javascript1.0"
            | "text/javascript1.1"
            | "text/javascript1.2"
            | "text/javascript1.3"
            | "text/javascript1.4"
            | "text/javascript1.5"
            | "text/jscript"
            | "text/livescript"
    )
}

pub(super) fn attach_oopif_remote_child(
    frame: &mut FrameState,
    headers: &[(String, String)],
    matching_slots: &[(u32, u32, String, Option<String>)],
    oopif_fid: u64,
    effective_base_url: &str,
) {
    let oopif_origin = headers
        .iter()
        .find_map(|(k, v)| {
            k.eq_ignore_ascii_case("x-axp-oopif-origin")
                .then(|| v.trim().to_owned())
        })
        .unwrap_or_else(|| normalized_origin(effective_base_url));
    let oopif_slot = headers
        .iter()
        .find_map(|(k, v)| {
            k.eq_ignore_ascii_case("x-axp-oopif-slot")
                .then(|| v.trim().parse::<u32>().ok())
                .flatten()
        })
        .or_else(|| matching_slots.first().map(|s| s.0));
    if let Some(iframe_slot) = oopif_slot {
        let name = frame
            .dom
            .get(iframe_slot)
            .and_then(|n| n.attr("name"))
            .unwrap_or("")
            .to_owned();
        let parent_fid = frame.frame_tree.current_doc_frame_id();
        frame.child_frames.remove(&iframe_slot);
        frame.pending_iframes.remove(&iframe_slot);
        frame.frame_tree.attach_remote_child_frame(
            parent_fid,
            oopif_fid,
            iframe_slot,
            &name,
            effective_base_url,
            &oopif_origin,
        );
    }
}

fn extract_font_face_blocks(css: &str) -> Vec<&str> {
    let mut blocks = Vec::new();
    let mut rest = css;
    while let Some(idx) = rest.find('@') {
        let after_at = &rest[idx + 1..];
        let is_font_face = after_at
            .get(..9)
            .is_some_and(|p| p.eq_ignore_ascii_case("font-face"));
        if !is_font_face {
            rest = after_at;
            continue;
        }
        let after_kw = &after_at[9..];
        let Some(open) = after_kw.find('{') else {
            break;
        };
        let body = &after_kw[open + 1..];
        let Some(close) = body.find('}') else {
            break;
        };
        blocks.push(&body[..close]);
        rest = &body[close + 1..];
    }
    blocks
}

/// Extract `@font-face` rules from `css`, resolve relative `url(...)` sources against `base_url`,
/// register them on `frame.font_faces`, decode inline `data:` URLs immediately, and queue
/// deduplicated `WireSubresourceKind::Font` hints.
pub(super) fn register_font_faces_from_css(frame: &mut FrameState, css: &str, base_url: &str) {
    for block in extract_font_face_blocks(css) {
        let Some(mut rule) = crate::font_face::parse_font_face_rule(block) else {
            continue;
        };
        for src in &mut rule.sources {
            if let crate::font_face::FontFaceSrc::Url { url, .. } = src {
                let trimmed = url.trim();
                let is_data = trimmed
                    .get(..5)
                    .is_some_and(|p| p.eq_ignore_ascii_case("data:"));
                if !trimmed.is_empty() && !is_data {
                    *url = resolve_url_against_base(base_url, trimmed);
                }
            }
        }
        if frame.font_faces.contains_rule(&rule) {
            continue;
        }
        let Some(raw_url) = rule.preferred_font_src_url().map(str::to_owned) else {
            continue;
        };
        if raw_url
            .get(..5)
            .is_some_and(|p| p.eq_ignore_ascii_case("data:"))
        {
            match crate::js::decode_data_url(&raw_url, 16 * 1024 * 1024)
                .and_then(|resp| crate::font_decode::decode_web_font(&resp.body_bytes).ok())
            {
                Some(sfnt) => {
                    rule.bytes = Some(sfnt);
                    rule.load_state = crate::font_face::FontFaceLoadState::Loaded;
                    frame.styles_dirty = true;
                    frame.layout_dirty = true;
                }
                None => {
                    rule.bytes = None;
                    rule.load_state = crate::font_face::FontFaceLoadState::Error;
                }
            }
            frame.font_faces.register(rule);
            continue;
        }
        rule.load_state = crate::font_face::FontFaceLoadState::Loading;
        frame.font_faces.register(rule);
        let dedup_key = format!("font:{raw_url}");
        if frame.seen_subresource_urls.insert(dedup_key) {
            frame
                .pending_tick_subresources
                .push(axp_browser_ipc::WireSubresourceHint::get(
                    axp_browser_ipc::WireSubresourceKind::Font,
                    raw_url,
                ));
        }
    }
}
