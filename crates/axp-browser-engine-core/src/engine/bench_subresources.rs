//! Dynamic DOM subresource discovery and epoch caching for benchmark-mode ticks.

use std::cell::RefCell;
use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};

use axp_browser_ipc::{WireSubresourceHint, WireSubresourceKind};

use crate::dom::NodeKind;

use super::frame_state::FrameState;
use super::subresource_ingest::{has_document_hint, resolve_url_against_base, strip_url_fragment};

fn should_skip_subresource_src(src: &str, is_iframe: bool) -> bool {
    let is_data = src
        .get(..5)
        .is_some_and(|p| p.eq_ignore_ascii_case("data:"));
    let is_blob = src
        .get(..5)
        .is_some_and(|p| p.eq_ignore_ascii_case("blob:"));
    is_data || (is_iframe && (is_blob || src.eq_ignore_ascii_case("about:blank")))
}

fn collect_nested_iframe_hints(frame: &mut FrameState, newly_found: &mut Vec<WireSubresourceHint>) {
    let mut nested = Vec::new();
    for child in frame.child_frames.values() {
        for slot in child.dom.iter_slots() {
            if !slot.tag().is_some_and(|t| t.eq_ignore_ascii_case("iframe"))
                || !child.dom.is_connected(slot.slot_index)
            {
                continue;
            }
            let Some(src) = slot.attr("src").map(str::trim).filter(|s| !s.is_empty()) else {
                continue;
            };
            if should_skip_subresource_src(src, true) {
                continue;
            }
            nested.push((src.to_owned(), resolve_url_against_base(&child.url, src)));
        }
    }
    for (src, resolved) in nested {
        let no_frag = strip_url_fragment(&resolved);
        let key = format!("iframe-nested:{no_frag}");
        let loaded = frame
            .child_frames
            .values()
            .any(|c| c.loaded && strip_url_fragment(&c.url) == no_frag);
        let pending = frame
            .pending_iframes
            .values()
            .any(|p| strip_url_fragment(&p.resolved_url) == no_frag);
        let queued = has_document_hint(
            &frame.pending_tick_subresources,
            &frame.url,
            &src,
            &resolved,
        ) || has_document_hint(newly_found, &frame.url, &src, &resolved);
        if !loaded && !pending && !queued && frame.seen_subresource_urls.insert(key) {
            newly_found.push(WireSubresourceHint::get(
                WireSubresourceKind::Document,
                resolved,
            ));
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct SubresourceScanEpoch {
    frame_addr: usize,
    document_epoch: u64,
    root_epoch: u64,
    child_count: usize,
    child_digest: u64,
}

thread_local! {
    static SUBRESOURCE_SCAN_EPOCHS: RefCell<HashMap<u64, SubresourceScanEpoch>> =
        RefCell::new(HashMap::new());
}

fn current_scan_epoch(frame: &FrameState) -> SubresourceScanEpoch {
    let mut child_digest = 0u64;
    for (&slot, child) in &frame.child_frames {
        let mut h = DefaultHasher::new();
        (
            slot,
            child.generation,
            child.dom.mutation_epoch(),
            child.loaded,
        )
            .hash(&mut h);
        child_digest = child_digest.wrapping_add(h.finish());
    }
    SubresourceScanEpoch {
        frame_addr: std::ptr::from_ref(frame) as usize,
        document_epoch: frame.document_epoch,
        root_epoch: frame.dom.mutation_epoch(),
        child_count: frame.child_frames.len(),
        child_digest,
    }
}

fn parse_iframe_seen_key(key: &str) -> Option<(u32, u32)> {
    let rest = key.strip_prefix("iframe:")?;
    let (slot_str, rest) = rest.split_once(':')?;
    let (gen_str, _) = rest.split_once(':')?;
    Some((slot_str.parse().ok()?, gen_str.parse().ok()?))
}

fn prune_stale_iframe_seen_urls(frame: &mut FrameState) {
    let dom = &frame.dom;
    let child_frames = &frame.child_frames;
    let pending_iframes = &frame.pending_iframes;
    frame.seen_subresource_urls.retain(|key| {
        let Some((slot, generation)) = parse_iframe_seen_key(key) else {
            return true;
        };
        child_frames
            .get(&slot)
            .is_some_and(|c| c.generation == generation)
            || pending_iframes
                .get(&slot)
                .is_some_and(|p| p.generation == generation)
            || dom.get_checked(slot, generation).is_some_and(|n| {
                n.tag().is_some_and(|t| t.eq_ignore_ascii_case("iframe")) && dom.is_connected(slot)
            })
    });
}

/// Scan the live DOM tree (skipping inert `<template>` subtrees and `<script nomodule>`)
/// for any newly added `<script src>` or `<iframe src>` elements not yet seen.
pub(super) fn discover_dynamic_dom_subresources(frame: &mut FrameState, max_hints: usize) {
    let scan_epoch = current_scan_epoch(frame);
    let unchanged = SUBRESOURCE_SCAN_EPOCHS.with(|c| {
        c.borrow()
            .get(&frame.frame_id)
            .is_some_and(|p| *p == scan_epoch)
    });
    if unchanged {
        return;
    }
    prune_stale_iframe_seen_urls(frame);
    let mut newly_found = Vec::new();
    let mut stack = vec![frame.dom.document_slot()];
    let mut visited = 0usize;
    while let Some(idx) = stack.pop() {
        if visited >= 200_000 {
            break;
        }
        let Some(slot) = frame.dom.get(idx) else {
            continue;
        };
        visited = visited.saturating_add(1);
        if slot
            .tag()
            .is_some_and(|t| t.eq_ignore_ascii_case("template"))
        {
            continue;
        }
        if matches!(slot.kind, NodeKind::Element { .. } | NodeKind::Document) {
            for &child in slot.children.iter().rev() {
                stack.push(child);
            }
        }
        let Some(tag) = slot.tag() else {
            continue;
        };
        let is_script = tag.eq_ignore_ascii_case("script");
        let is_iframe = tag.eq_ignore_ascii_case("iframe");
        if (!is_script && !is_iframe) || (is_script && slot.attr("nomodule").is_some()) {
            continue;
        }
        let Some(src) = slot.attr("src").map(str::trim).filter(|s| !s.is_empty()) else {
            continue;
        };
        if should_skip_subresource_src(src, is_iframe) {
            continue;
        }
        let resolved = resolve_url_against_base(&frame.url, src);
        if is_iframe {
            let no_frag = strip_url_fragment(&resolved);
            let key = format!("iframe:{}:{}:{no_frag}", slot.slot_index, slot.generation);
            let loaded = frame.child_frames.get(&slot.slot_index).is_some_and(|c| {
                c.generation == slot.generation && c.loaded && strip_url_fragment(&c.url) == no_frag
            });
            let pending = frame
                .pending_iframes
                .get(&slot.slot_index)
                .is_some_and(|p| {
                    p.generation == slot.generation
                        && strip_url_fragment(&p.resolved_url) == no_frag
                });
            let queued =
                has_document_hint(&frame.pending_tick_subresources, &frame.url, src, &resolved)
                    || has_document_hint(&newly_found, &frame.url, src, &resolved);
            if !loaded && !pending && !queued && frame.seen_subresource_urls.insert(key) {
                newly_found.push(WireSubresourceHint::get(
                    WireSubresourceKind::Document,
                    src.to_owned(),
                ));
            }
        } else if frame.seen_subresource_urls.insert(resolved) {
            newly_found.push(WireSubresourceHint::get(
                WireSubresourceKind::Script,
                src.to_owned(),
            ));
        }
    }
    collect_nested_iframe_hints(frame, &mut newly_found);
    let mut truncated = false;
    for hint in newly_found {
        if frame.pending_tick_subresources.len() >= max_hints {
            truncated = true;
            break;
        }
        frame.pending_tick_subresources.push(hint);
    }
    if !truncated {
        SUBRESOURCE_SCAN_EPOCHS.with(|c| {
            let mut map = c.borrow_mut();
            if map.len() > 256 && !map.contains_key(&frame.frame_id) {
                map.clear();
            }
            map.insert(frame.frame_id, scan_epoch);
        });
    }
}
