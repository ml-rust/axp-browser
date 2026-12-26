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
/// Returns `true` if matching slots existed and all were already executed.
pub(super) fn mark_script_slots_executed(frame: &mut FrameState, raw_url: &str) -> bool {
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
        return false;
    }
    let mut ran_new = false;
    for pair in matching_slots {
        if frame.executed_script_slots.insert(pair) {
            ran_new = true;
        }
    }
    !ran_new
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
