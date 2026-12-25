//! Script-slot tracking and OOPIF attachment helpers for [`super::subresource_ingest`].

use super::frame_state::{FrameState, normalized_origin};
use super::subresource_ingest::resolve_url_against_base;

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
