//! Nested `<iframe>` matching, finalization, and subresource discovery for cross-origin agents.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use axp_browser_ipc::{WireSubresourceHint, WireSubresourceKind};

use super::agent_pool::{AgentKey, AgentPool, HostedAgentDoc};
use super::agent_routing::{
    child_agent_limits, child_origin_for, drain_agent_messages, record_child_outcome,
    restore_agent_turn_state, sync_agent_local_storage, take_agent_turn_state,
};
use super::bench_subresources::{restore_turn_state, take_turn_state};
use super::frame_state::{FrameState, apply_turn_side_effects, normalized_origin, schemeful_site};
use super::subresource_ingest::{resolve_url_against_base, strip_url_fragment};
use crate::dom::SlabDom;
use crate::js::{ChildFrameDoc, FetchCacheMap, ImportMap, JsLimits};

/// Match connected `<iframe src>` elements hosted inside any [`OriginAgent`] document.
pub(super) fn match_agent_iframe_slots(
    pool: &mut AgentPool,
    resolved_no_frag: &str,
    raw_no_frag: &str,
) -> Vec<(u64, u32, u32, String, Option<String>)> {
    let mut out = Vec::new();
    for (_key, agent) in pool.iter_mut() {
        for doc in agent.docs.values() {
            for slot in doc.dom.iter_slots() {
                if !slot.tag().is_some_and(|t| t.eq_ignore_ascii_case("iframe"))
                    || !doc.dom.is_connected(slot.slot_index)
                {
                    continue;
                }
                let Some(src) = slot.attr("src").map(str::trim).filter(|s| !s.is_empty()) else {
                    continue;
                };
                if src.eq_ignore_ascii_case("about:blank")
                    || src
                        .get(..5)
                        .is_some_and(|p| p.eq_ignore_ascii_case("blob:"))
                {
                    continue;
                }
                let slot_resolved = resolve_url_against_base(&doc.url, src);
                if strip_url_fragment(&slot_resolved) == resolved_no_frag
                    || strip_url_fragment(src) == raw_no_frag
                {
                    out.push((
                        doc.frame_id,
                        slot.slot_index,
                        slot.generation,
                        slot_resolved,
                        slot.attr("sandbox").map(str::to_owned),
                    ));
                }
            }
        }
    }
    out
}

/// Finalize a nested `<iframe src>` discovered inside a cross-origin [`OriginAgent`] document.
///
/// Same-origin grandchildren (`A -> B -> A_inner`) execute in the top-level agent `A` with
/// `parent` pointing at the remote `B` frame and `top` pointing at the local `A` root.
/// Cross-origin grandchildren (`A -> B -> C`) execute in their own `OriginAgent`.
#[allow(clippy::too_many_arguments)]
pub(super) fn finalize_nested_agent_iframe(
    frame: &mut FrameState,
    parent_frame_id: u64,
    iframe_slot: u32,
    generation: u32,
    iframe_url: &str,
    child_dom: SlabDom,
    opaque_origin: bool,
    allow_scripts: bool,
    limits: JsLimits,
    fetch_cache: &Arc<FetchCacheMap>,
    storage_store: &mut HashMap<(String, String), HashMap<String, String>>,
    pending_fetch_meta: &mut HashMap<
        u64,
        (crate::js::FetchCacheMode, Vec<(String, String)>, String),
    >,
) {
    let url_no_frag = strip_url_fragment(iframe_url);
    let already_loaded = frame
        .frame_tree
        .children_of(parent_frame_id)
        .iter()
        .any(|&cid| {
            frame.frame_tree.node(cid).is_some_and(|n| {
                n.iframe_slot == Some(iframe_slot)
                    && strip_url_fragment(&n.url) == url_no_frag
                    && (frame.agent_pool.key_for_frame(cid).is_some()
                        || frame.frame_tree.is_local_frame(cid))
            })
        });
    if already_loaded {
        return;
    }

    let (child_frame_id, local_doc_id) =
        frame
            .frame_tree
            .attach_child_under_frame(parent_frame_id, iframe_slot, "");
    let child_origin = child_origin_for(iframe_url, opaque_origin);
    let epoch = frame.frame_tree.update_navigation(
        child_frame_id,
        iframe_url,
        &child_origin,
        opaque_origin,
        allow_scripts,
    );
    let top_origin = normalized_origin(&frame.url);
    let manifest = if allow_scripts {
        super::bench::collect_ordered_scripts(&child_dom, iframe_url)
    } else {
        super::bench::ScriptManifest::default()
    };
    let mut classic_scripts = Vec::new();
    let mut module_entries = Vec::new();
    for entry in &manifest.entries {
        match entry {
            super::bench::PendingScriptEntry::InlineClassic(src) => {
                classic_scripts.push(src.clone());
            }
            super::bench::PendingScriptEntry::InlineModule(src) => {
                module_entries.push((iframe_url.to_owned(), src.clone()));
            }
            _ => {}
        }
    }

    if !opaque_origin && child_origin == top_origin {
        if let Some(dropped_key) = frame.agent_pool.detach_frame(child_frame_id) {
            frame
                .port_table
                .close_agent_ports(&super::port_table::PortOwner::ChildAgent(dropped_key));
        }
        frame
            .frame_tree
            .attach_local_doc(child_frame_id, local_doc_id);
        frame.child_frames.insert(
            local_doc_id,
            ChildFrameDoc {
                dom: child_dom,
                url: iframe_url.to_owned(),
                generation,
                loaded: true,
                write_buf: String::new(),
                opaque_origin: false,
                allow_scripts,
                inherited_origin_url: None,
            },
        );
        let mut outbound = Vec::new();
        if allow_scripts && frame.js_actor.is_some() {
            if classic_scripts.len() > 1 {
                classic_scripts = vec![classic_scripts.join("\n;\n")];
            }
            let top_key = (schemeful_site(&frame.url), normalized_origin(&frame.url));
            let mut local_storage = storage_store.remove(&top_key).unwrap_or_default();
            let turn_state = take_turn_state(frame, &mut local_storage);
            let url = frame.url.clone();
            let raf_mode = frame.js_raf_mode;
            let farbling_seed = frame.js_farbling_seed;
            let module_sources = Arc::clone(&frame.module_sources);
            let import_map = Arc::new(manifest.import_map);
            if let Some(actor) = frame.js_actor.as_mut() {
                let (returned, outcome, err) = actor.run_child_iframe(
                    turn_state,
                    local_doc_id,
                    generation,
                    classic_scripts,
                    module_entries,
                    limits,
                    Some(url),
                    Arc::clone(fetch_cache),
                    module_sources,
                    import_map,
                    raf_mode,
                    farbling_seed,
                );
                restore_turn_state(frame, &mut local_storage, returned);
                if let Some(error) = err {
                    frame.last_script_error = Some(error.to_string());
                }
                apply_turn_side_effects(frame, &outcome);
                outbound.extend(outcome.outbound_agent_messages);
            } else {
                restore_turn_state(frame, &mut local_storage, turn_state);
            }
            storage_store.insert(top_key, local_storage);
        }
        drain_agent_messages(
            frame,
            &mut outbound,
            limits,
            fetch_cache,
            storage_store,
            pending_fetch_meta,
        );
        return;
    }

    // Cross-origin grandchild (e.g. A -> B -> C): attach to its own OriginAgent.
    frame.frame_tree.detach_local_doc(child_frame_id);
    let key = if opaque_origin {
        AgentKey::Opaque(child_frame_id)
    } else {
        AgentKey::Origin(child_origin.clone())
    };
    let doc = HostedAgentDoc {
        frame_id: child_frame_id,
        doc_id: Some(local_doc_id),
        iframe_slot,
        generation,
        url: iframe_url.to_owned(),
        origin: child_origin.clone(),
        opaque_origin,
        allow_scripts,
        epoch,
        dom: child_dom,
        scroll_x: 0.0,
        scroll_y: 0.0,
        session_storage: HashMap::new(),
        pending_cookie_writes: Vec::new(),
        module_sources: Arc::new(HashMap::new()),
        import_map: Arc::new(manifest.import_map),
    };
    let Ok(spawned_new) = frame.agent_pool.attach_doc(key.clone(), doc) else {
        return;
    };
    if spawned_new && !opaque_origin && child_origin != "null" {
        let top_site = schemeful_site(&frame.url);
        let seeded = storage_store
            .get(&(top_site, child_origin.clone()))
            .cloned()
            .unwrap_or_default();
        if let Some(agent) = frame.agent_pool.get_agent_mut(&key) {
            agent.local_storage = seeded;
        }
    }
    let mut outbound = Vec::new();
    let mut ls_snapshot: Option<(HashMap<String, String>, HashMap<String, String>)> = None;
    if allow_scripts {
        let child_limits = child_agent_limits(limits);
        let parent_tree = frame.frame_tree.clone();
        let module_sources = Arc::clone(&frame.module_sources);
        let raf_mode = frame.js_raf_mode;
        let farbling_seed = frame.js_farbling_seed;
        if let Some(agent) = frame.agent_pool.get_agent_mut(&key) {
            let before_ls = agent.local_storage.clone();
            let turn_state = take_agent_turn_state(agent, &parent_tree);
            let is_primary = spawned_new || child_frame_id == agent.primary_frame_id;
            let (returned, outcome, err) = if is_primary {
                agent.actor.eval_document_scripts(
                    turn_state,
                    child_limits,
                    Some(iframe_url.to_owned()),
                    Some(0),
                    false,
                    Arc::clone(fetch_cache),
                    module_sources,
                    raf_mode,
                    farbling_seed,
                )
            } else {
                if classic_scripts.len() > 1 {
                    classic_scripts = vec![classic_scripts.join("\n;\n")];
                }
                agent.actor.run_child_iframe(
                    turn_state,
                    local_doc_id,
                    generation,
                    classic_scripts,
                    module_entries,
                    child_limits,
                    Some(iframe_url.to_owned()),
                    Arc::clone(fetch_cache),
                    module_sources,
                    Arc::new(ImportMap::default()),
                    raf_mode,
                    farbling_seed,
                )
            };
            restore_agent_turn_state(agent, returned);
            ls_snapshot = Some((before_ls, agent.local_storage.clone()));
            if let Some(error) = err {
                frame.last_script_error = Some(error.to_string());
            }
            record_child_outcome(
                frame,
                &child_origin,
                &outcome,
                pending_fetch_meta,
                &mut outbound,
            );
        }
    }
    if let Some((before_ls, after_ls)) = ls_snapshot {
        sync_agent_local_storage(
            frame,
            &child_origin,
            opaque_origin,
            &before_ls,
            &after_ls,
            storage_store,
        );
    }
    drain_agent_messages(
        frame,
        &mut outbound,
        limits,
        fetch_cache,
        storage_store,
        pending_fetch_meta,
    );
}

/// Discover nested `<iframe src>` hints inside same-origin `frame.child_frames`.
pub(super) fn collect_nested_iframe_hints(
    frame: &mut FrameState,
    newly_found: &mut Vec<WireSubresourceHint>,
) {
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
            if src
                .get(..5)
                .is_some_and(|p| p.eq_ignore_ascii_case("data:") || p.eq_ignore_ascii_case("blob:"))
                || src.eq_ignore_ascii_case("about:blank")
            {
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
        let has_hint = |hints: &[WireSubresourceHint]| {
            hints.iter().any(|h| {
                h.kind == WireSubresourceKind::Document
                    && (strip_url_fragment(&h.raw_url) == strip_url_fragment(&src)
                        || strip_url_fragment(&resolve_url_against_base(&frame.url, &h.raw_url))
                            == no_frag)
            })
        };
        if !loaded
            && !pending
            && !has_hint(&frame.pending_tick_subresources)
            && !has_hint(newly_found)
            && frame.seen_subresource_urls.insert(key)
        {
            newly_found.push(WireSubresourceHint::get(
                WireSubresourceKind::Document,
                resolved,
            ));
        }
    }
}

/// Discover `<iframe src>` subresource hints inside hosted cross-origin agent documents.
pub(super) fn collect_agent_iframe_hints(
    pool: &mut AgentPool,
    parent_url: &str,
    seen_subresource_urls: &mut HashSet<String>,
    pending_tick_subresources: &[WireSubresourceHint],
    newly_found: &mut Vec<WireSubresourceHint>,
) {
    let mut nested = Vec::new();
    for (_key, agent) in pool.iter_mut() {
        for doc in agent.docs.values() {
            for slot in doc.dom.iter_slots() {
                if !slot.tag().is_some_and(|t| t.eq_ignore_ascii_case("iframe"))
                    || !doc.dom.is_connected(slot.slot_index)
                {
                    continue;
                }
                let Some(src) = slot.attr("src").map(str::trim).filter(|s| !s.is_empty()) else {
                    continue;
                };
                if src.get(..5).is_some_and(|p| {
                    p.eq_ignore_ascii_case("data:") || p.eq_ignore_ascii_case("blob:")
                }) || src.eq_ignore_ascii_case("about:blank")
                {
                    continue;
                }
                nested.push(resolve_url_against_base(&doc.url, src));
            }
        }
    }
    for resolved in nested {
        let no_frag = strip_url_fragment(&resolved);
        let key = format!("iframe-agent:{no_frag}");
        let queued = pending_tick_subresources.iter().any(|h| {
            h.kind == WireSubresourceKind::Document
                && strip_url_fragment(&resolve_url_against_base(parent_url, &h.raw_url)) == no_frag
        }) || newly_found.iter().any(|h| {
            h.kind == WireSubresourceKind::Document
                && strip_url_fragment(&resolve_url_against_base(parent_url, &h.raw_url)) == no_frag
        });
        if !queued && seen_subresource_urls.insert(key) {
            newly_found.push(WireSubresourceHint::get(
                WireSubresourceKind::Document,
                resolved,
            ));
        }
    }
}
