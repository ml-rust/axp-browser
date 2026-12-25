//! Dynamic `<script>` and `<img>` event dispatch for completed subresources.

use std::collections::HashMap;
use std::sync::Arc;

use axp_browser_ipc::{WireSubresourceHint, WireSubresourceKind};

use crate::dom::NodeSlot;
use crate::js::{FetchCacheMap, JsLimits, JsRunOutcome};

use super::bench_subresources::{
    find_matching_dynamic_tag_slots, is_modulepreload_rel, is_stylesheet_rel, restore_turn_state,
    should_skip_subresource_src, take_turn_state,
};
use super::frame_state::{FrameState, append_pending_fetch_hints, apply_turn_side_effects};
use super::script_manifest::MAX_MODULE_GRAPH_SCRIPTS;
use super::subresource_ingest::resolve_url_against_base;

pub(super) fn scan_dynamic_link_subresource(
    frame: &mut FrameState,
    slot: &NodeSlot,
    newly_found: &mut Vec<WireSubresourceHint>,
) {
    let rel = slot.attr("rel");
    let Some(href) = slot.attr("href").map(str::trim).filter(|s| !s.is_empty()) else {
        return;
    };
    if is_modulepreload_rel(rel) {
        queue_dynamic_modulepreload_hint(frame, &href.to_owned(), newly_found);
    } else if is_stylesheet_rel(rel) {
        queue_dynamic_stylesheet_hint(
            frame,
            slot.slot_index,
            slot.generation,
            &href.to_owned(),
            newly_found,
        );
    }
}

fn queue_dynamic_modulepreload_hint(
    frame: &mut FrameState,
    href: &str,
    newly_found: &mut Vec<WireSubresourceHint>,
) {
    if should_skip_subresource_src(href, false)
        || frame.module_script_urls.len() >= MAX_MODULE_GRAPH_SCRIPTS
    {
        return;
    }
    let resolved = resolve_url_against_base(&frame.url, href);
    if !frame.module_sources.contains_key(&resolved)
        && frame.seen_subresource_urls.insert(resolved.clone())
    {
        frame.module_script_urls.insert(resolved.clone());
        newly_found.push(WireSubresourceHint::get(
            WireSubresourceKind::Script,
            resolved,
        ));
    }
}

fn queue_dynamic_stylesheet_hint(
    frame: &mut FrameState,
    slot_index: u32,
    generation: u32,
    href: &str,
    newly_found: &mut Vec<WireSubresourceHint>,
) {
    if should_skip_subresource_src(href, false) {
        return;
    }
    let resolved = resolve_url_against_base(&frame.url, href);
    if frame
        .seen_subresource_urls
        .insert(format!("stylesheet:{slot_index}:{generation}:{resolved}"))
    {
        newly_found.push(WireSubresourceHint::get(
            WireSubresourceKind::Stylesheet,
            resolved,
        ));
    }
}

pub(super) type PendingFetchMetaMap =
    HashMap<u64, (crate::js::FetchCacheMode, Vec<(String, String)>, String)>;

#[allow(clippy::too_many_arguments)]
pub(super) fn dispatch_dynamic_script_event_on_frame(
    frame: &mut FrameState,
    raw_url: &str,
    event_type: &str,
    limits: JsLimits,
    fetch_cache: &Arc<FetchCacheMap>,
    local_storage: &mut HashMap<String, String>,
    origin: &str,
    pending_fetch_meta: &mut PendingFetchMetaMap,
) {
    dispatch_dynamic_element_event_on_frame(
        frame,
        "script",
        raw_url,
        event_type,
        limits,
        fetch_cache,
        local_storage,
        origin,
        pending_fetch_meta,
    );
}

#[allow(clippy::too_many_arguments)]
pub(super) fn dispatch_dynamic_image_event_on_frame(
    frame: &mut FrameState,
    raw_url: &str,
    event_type: &str,
    limits: JsLimits,
    fetch_cache: &Arc<FetchCacheMap>,
    local_storage: &mut HashMap<String, String>,
    origin: &str,
    pending_fetch_meta: &mut PendingFetchMetaMap,
) {
    dispatch_dynamic_element_event_on_frame(
        frame,
        "img",
        raw_url,
        event_type,
        limits,
        fetch_cache,
        local_storage,
        origin,
        pending_fetch_meta,
    );
}

#[allow(clippy::too_many_arguments)]
pub(super) fn dispatch_dynamic_stylesheet_event_on_frame(
    frame: &mut FrameState,
    raw_url: &str,
    event_type: &str,
    limits: JsLimits,
    fetch_cache: &Arc<FetchCacheMap>,
    local_storage: &mut HashMap<String, String>,
    origin: &str,
    pending_fetch_meta: &mut PendingFetchMetaMap,
) {
    let link_slots = find_matching_stylesheet_link_slots(frame, raw_url);
    dispatch_slots_event_on_frame(
        frame,
        link_slots,
        event_type,
        limits,
        fetch_cache,
        local_storage,
        origin,
        pending_fetch_meta,
    );
}

fn find_matching_stylesheet_link_slots(frame: &FrameState, raw_url: &str) -> Vec<(u32, u32)> {
    let resolved = super::subresource_ingest::resolve_url_against_base(&frame.url, raw_url);
    frame
        .dom
        .iter_slots()
        .filter_map(|slot| {
            if !slot.tag().is_some_and(|t| t.eq_ignore_ascii_case("link"))
                || !frame.dom.is_connected(slot.slot_index)
                || frame
                    .completed_script_slots
                    .contains(&(slot.slot_index, slot.generation))
            {
                return None;
            }
            let is_sheet = slot.attr("rel").is_some_and(|rel| {
                rel.split_ascii_whitespace()
                    .any(|tok| tok.eq_ignore_ascii_case("stylesheet"))
            });
            if !is_sheet {
                return None;
            }
            let href = slot.attr("href")?.trim();
            let slot_resolved =
                super::subresource_ingest::resolve_url_against_base(&frame.url, href);
            (slot_resolved == resolved || href == raw_url)
                .then_some((slot.slot_index, slot.generation))
        })
        .collect()
}

#[allow(clippy::too_many_arguments)]
fn dispatch_dynamic_element_event_on_frame(
    frame: &mut FrameState,
    tag_name: &str,
    raw_url: &str,
    event_type: &str,
    limits: JsLimits,
    fetch_cache: &Arc<FetchCacheMap>,
    local_storage: &mut HashMap<String, String>,
    origin: &str,
    pending_fetch_meta: &mut PendingFetchMetaMap,
) {
    let script_slots = find_matching_dynamic_tag_slots(frame, tag_name, raw_url);
    dispatch_slots_event_on_frame(
        frame,
        script_slots,
        event_type,
        limits,
        fetch_cache,
        local_storage,
        origin,
        pending_fetch_meta,
    );
}

#[allow(clippy::too_many_arguments)]
fn dispatch_slots_event_on_frame(
    frame: &mut FrameState,
    script_slots: Vec<(u32, u32)>,
    event_type: &str,
    limits: JsLimits,
    fetch_cache: &Arc<FetchCacheMap>,
    local_storage: &mut HashMap<String, String>,
    origin: &str,
    pending_fetch_meta: &mut PendingFetchMetaMap,
) {
    if script_slots.is_empty() || frame.js_actor.is_none() {
        return;
    }
    for &pair in &script_slots {
        frame.completed_script_slots.insert(pair);
    }
    let frame_url = frame.url.clone();
    let raf_mode = frame.js_raf_mode;
    let farbling_seed = frame.js_farbling_seed;
    for (slot_idx, slot_gen) in script_slots {
        let turn_state = take_turn_state(frame, local_storage);
        let (returned, dispatch_res) = match frame.js_actor.as_mut() {
            Some(actor) => actor.dispatch_dom_event(
                turn_state,
                slot_idx,
                slot_gen,
                event_type.to_owned(),
                false,
                false,
                None,
                limits,
                Some(frame_url.clone()),
                Arc::clone(fetch_cache),
                raf_mode,
                farbling_seed,
            ),
            None => (turn_state, Ok(JsRunOutcome::default())),
        };
        restore_turn_state(frame, local_storage, returned);
        match dispatch_res {
            Ok(outcome) => {
                apply_turn_side_effects(frame, &outcome);
                append_pending_fetch_hints(
                    &mut frame.pending_tick_subresources,
                    &outcome.pending_fetches,
                );
                for pf in &outcome.pending_fetches {
                    let req_origin = pf
                        .request_origin
                        .clone()
                        .unwrap_or_else(|| origin.to_owned());
                    pending_fetch_meta.insert(
                        pf.request_id,
                        (pf.cache_mode, pf.headers.clone(), req_origin),
                    );
                }
            }
            Err(error) => frame.last_script_error = Some(error.to_string()),
        }
    }
}

/// Dispatch `load` or `error` on matching `<img>` elements (connected or detached)
/// inside any hosted cross-origin [`super::agent_pool::OriginAgent`] document.
#[allow(clippy::too_many_arguments)]
pub(super) fn dispatch_dynamic_image_event_on_agents(
    frame: &mut FrameState,
    raw_url: &str,
    event_type: &str,
    limits: JsLimits,
    fetch_cache: &Arc<FetchCacheMap>,
    storage_store: &mut HashMap<(String, String), HashMap<String, String>>,
    pending_fetch_meta: &mut PendingFetchMetaMap,
) {
    let matches = find_matching_agent_tag_slots(frame, "img", raw_url, "agent-img-done");
    if matches.is_empty() {
        return;
    }
    let child_limits = super::agent_routing::child_agent_limits(limits);
    let parent_tree = frame.frame_tree.clone();
    let raf_mode = frame.js_raf_mode;
    let farbling_seed = frame.js_farbling_seed;
    let mut outbound = Vec::new();
    for (key, doc_frame_id, slot_idx, slot_gen, doc_url, doc_origin, opaque) in matches {
        let done_key = format!("agent-img-done:{doc_frame_id}:{slot_idx}:{slot_gen}");
        frame.seen_subresource_urls.insert(done_key);
        let mut ls_snapshot = None;
        if let Some(agent) = frame.agent_pool.get_agent_mut(&key) {
            let before_ls = agent.local_storage.clone();
            let turn_state = super::agent_routing::take_agent_turn_state(agent, &parent_tree);
            let (returned, dispatch_res) = agent.actor.dispatch_dom_event(
                turn_state,
                slot_idx,
                slot_gen,
                event_type.to_owned(),
                false,
                false,
                None,
                child_limits,
                Some(doc_url),
                Arc::clone(fetch_cache),
                raf_mode,
                farbling_seed,
            );
            super::agent_routing::restore_agent_turn_state(agent, returned);
            let after_ls = agent.local_storage.clone();
            ls_snapshot = Some((before_ls, after_ls));
            match dispatch_res {
                Ok(outcome) => super::agent_routing::record_child_outcome(
                    frame,
                    &doc_origin,
                    &outcome,
                    pending_fetch_meta,
                    &mut outbound,
                ),
                Err(error) => frame.last_script_error = Some(error.to_string()),
            }
        }
        if let Some((before_ls, after_ls)) = ls_snapshot {
            super::agent_routing::sync_agent_local_storage(
                frame,
                &doc_origin,
                opaque,
                &before_ls,
                &after_ls,
                storage_store,
            );
        }
    }
    if !outbound.is_empty() {
        super::agent_routing::drain_agent_messages(
            frame,
            &mut outbound,
            limits,
            fetch_cache,
            storage_store,
            pending_fetch_meta,
        );
    }
}

/// Evaluate a dynamic `<script src>` (when `source` is `Some`) and dispatch `load` or `error`
/// inside any hosted cross-origin [`super::agent_pool::OriginAgent`] that requested it.
///
/// Returns `true` when at least one agent `<script>` element matched `raw_url`, so the caller
/// does not evaluate a cross-origin child script in the top-level realm.
#[allow(clippy::too_many_arguments)]
pub(super) fn ingest_agent_script_subresource(
    frame: &mut FrameState,
    raw_url: &str,
    event_type: &str,
    source: Option<&str>,
    limits: JsLimits,
    fetch_cache: &Arc<FetchCacheMap>,
    storage_store: &mut HashMap<(String, String), HashMap<String, String>>,
    pending_fetch_meta: &mut PendingFetchMetaMap,
) -> bool {
    let matches = find_matching_agent_tag_slots(frame, "script", raw_url, "agent-script-done");
    if matches.is_empty() {
        return false;
    }
    let child_limits = super::agent_routing::child_agent_limits(limits);
    let parent_tree = frame.frame_tree.clone();
    let module_sources = Arc::clone(&frame.module_sources);
    let raf_mode = frame.js_raf_mode;
    let farbling_seed = frame.js_farbling_seed;
    let mut outbound = Vec::new();
    for m in matches {
        run_one_agent_script(
            frame,
            m,
            event_type,
            source,
            child_limits,
            &parent_tree,
            fetch_cache,
            &module_sources,
            raf_mode,
            farbling_seed,
            storage_store,
            pending_fetch_meta,
            &mut outbound,
        );
    }
    if !outbound.is_empty() {
        super::agent_routing::drain_agent_messages(
            frame,
            &mut outbound,
            limits,
            fetch_cache,
            storage_store,
            pending_fetch_meta,
        );
    }
    true
}

#[allow(clippy::too_many_arguments)]
fn run_one_agent_script(
    frame: &mut FrameState,
    (key, doc_frame_id, slot_idx, slot_gen, doc_url, doc_origin, opaque): AgentTagMatch,
    event_type: &str,
    source: Option<&str>,
    child_limits: JsLimits,
    parent_tree: &super::frame_tree::EngineFrameTree,
    fetch_cache: &Arc<FetchCacheMap>,
    module_sources: &Arc<HashMap<String, crate::js::ModuleFetchResponse>>,
    raf_mode: crate::js::RafMode,
    farbling_seed: Option<crate::js::FarblingSeed>,
    storage_store: &mut HashMap<(String, String), HashMap<String, String>>,
    pending_fetch_meta: &mut PendingFetchMetaMap,
    outbound: &mut Vec<super::agent_pool::CrossAgentMessage>,
) {
    let done_key = format!("agent-script-done:{doc_frame_id}:{slot_idx}:{slot_gen}");
    frame.seen_subresource_urls.insert(done_key);
    let mut ls_snapshot = None;
    let mut eval_outcome = None;
    let mut dispatch_outcome = None;
    let mut script_err = None;
    if let Some(agent) = frame.agent_pool.get_agent_mut(&key) {
        let before_ls = agent.local_storage.clone();
        if let Some(src) = source.filter(|s| !s.trim().is_empty()) {
            let turn_state = super::agent_routing::take_agent_turn_state(agent, parent_tree);
            let (returned, eval_res) = agent.actor.eval_script(
                turn_state,
                src.to_owned(),
                child_limits,
                Some(doc_url.clone()),
                Arc::clone(fetch_cache),
                Arc::clone(module_sources),
                Arc::new(crate::js::ImportMap::default()),
                raf_mode,
                farbling_seed,
            );
            super::agent_routing::restore_agent_turn_state(agent, returned);
            match eval_res {
                Ok(outcome) => eval_outcome = Some(outcome),
                Err(error) => script_err = Some(error.to_string()),
            }
        }
        let turn_state = super::agent_routing::take_agent_turn_state(agent, parent_tree);
        let (returned, dispatch_res) = agent.actor.dispatch_dom_event(
            turn_state,
            slot_idx,
            slot_gen,
            event_type.to_owned(),
            false,
            false,
            None,
            child_limits,
            Some(doc_url),
            Arc::clone(fetch_cache),
            raf_mode,
            farbling_seed,
        );
        super::agent_routing::restore_agent_turn_state(agent, returned);
        let after_ls = agent.local_storage.clone();
        ls_snapshot = Some((before_ls, after_ls));
        match dispatch_res {
            Ok(outcome) => dispatch_outcome = Some(outcome),
            Err(error) => script_err = Some(error.to_string()),
        }
    }
    if let Some(err_str) = script_err {
        frame.last_script_error = Some(err_str);
    }
    if let Some(outcome) = eval_outcome {
        super::agent_routing::record_child_outcome(
            frame,
            &doc_origin,
            &outcome,
            pending_fetch_meta,
            outbound,
        );
    }
    if let Some(outcome) = dispatch_outcome {
        super::agent_routing::record_child_outcome(
            frame,
            &doc_origin,
            &outcome,
            pending_fetch_meta,
            outbound,
        );
    }
    if let Some((before_ls, after_ls)) = ls_snapshot {
        super::agent_routing::sync_agent_local_storage(
            frame,
            &doc_origin,
            opaque,
            &before_ls,
            &after_ls,
            storage_store,
        );
    }
}

type AgentTagMatch = (
    super::agent_pool::AgentKey,
    u64,
    u32,
    u32,
    String,
    String,
    bool,
);

fn find_matching_agent_tag_slots(
    frame: &mut FrameState,
    tag_name: &str,
    raw_url: &str,
    done_prefix: &str,
) -> Vec<AgentTagMatch> {
    let allow_detached = tag_name.eq_ignore_ascii_case("img");
    let mut out = Vec::new();
    let seen = &frame.seen_subresource_urls;
    for (key, agent) in frame.agent_pool.iter_mut() {
        for doc in agent.docs.values() {
            let resolved_target =
                super::subresource_ingest::resolve_url_against_base(&doc.url, raw_url);
            for slot in doc.dom.iter_slots() {
                if !slot.tag().is_some_and(|t| t.eq_ignore_ascii_case(tag_name)) {
                    continue;
                }
                if !allow_detached && !doc.dom.is_connected(slot.slot_index) {
                    continue;
                }
                let done_key = format!(
                    "{done_prefix}:{}:{}:{}",
                    doc.frame_id, slot.slot_index, slot.generation
                );
                if seen.contains(&done_key) {
                    continue;
                }
                let Some(src) = slot.attr("src").map(str::trim).filter(|s| !s.is_empty()) else {
                    continue;
                };
                let slot_resolved =
                    super::subresource_ingest::resolve_url_against_base(&doc.url, src);
                if slot_resolved == resolved_target || slot_resolved == raw_url || src == raw_url {
                    out.push((
                        key.clone(),
                        doc.frame_id,
                        slot.slot_index,
                        slot.generation,
                        doc.url.clone(),
                        doc.origin.clone(),
                        doc.opaque_origin,
                    ));
                }
            }
        }
    }
    out
}
