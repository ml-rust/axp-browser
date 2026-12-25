//! Nested `<iframe>` matching, finalization, and subresource discovery for cross-origin agents.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use axp_browser_ipc::{WireSubresourceHint, WireSubresourceKind};

use super::agent_pool::{AgentKey, AgentPool, HostedAgentDoc};
use super::agent_routing::{
    PendingFetchMetaMap, child_origin_for, drain_agent_messages, run_child_agent_initial_scripts,
};
use super::bench_subresources::{restore_turn_state, take_turn_state};
use super::frame_state::{FrameState, apply_turn_side_effects, normalized_origin, schemeful_site};
use super::subresource_ingest::{resolve_url_against_base, strip_url_fragment};
use crate::dom::SlabDom;
use crate::js::{ChildFrameDoc, FetchCacheMap, ImportMap, JsLimits};

/// Pending dynamic `<iframe srcdoc="...">` discovered inside a cross-origin agent document.
pub(super) type PendingAgentSrcdoc = (u64, u32, u32, String, String, String, Option<String>);

fn collect_manifest_inline_scripts(
    child_dom: &SlabDom,
    iframe_url: &str,
    allow_scripts: bool,
) -> (Vec<String>, Vec<(String, String)>, ImportMap) {
    let manifest = if allow_scripts {
        super::bench::collect_ordered_scripts(child_dom, iframe_url)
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
    (classic_scripts, module_entries, manifest.import_map)
}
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
    pending_fetch_meta: &mut PendingFetchMetaMap,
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
    if let Some(parent_meta) = frame
        .agent_pool
        .key_for_frame(parent_frame_id)
        .and_then(|k| frame.agent_pool.get_agent(k))
        .and_then(|a| a.docs.get(&parent_frame_id))
    {
        let vp_size = super::iframe_paint::iframe_attr_viewport_size(&parent_meta.dom, iframe_slot);
        let policy = crate::js::dom_bridge_doc::extract_meta_referrer_policy(&parent_meta.dom);
        let referrer =
            crate::js::dom_bridge_doc::apply_referrer_policy(policy, &parent_meta.url, iframe_url);
        frame.frame_tree.set_viewport_size(child_frame_id, vp_size);
        frame.frame_tree.set_referrer(child_frame_id, &referrer);
    }
    let top_origin = normalized_origin(&frame.url);
    let (classic_scripts, module_entries, import_map) =
        collect_manifest_inline_scripts(&child_dom, iframe_url, allow_scripts);

    if !opaque_origin && child_origin == top_origin {
        finalize_same_origin_grandchild(
            frame,
            parent_frame_id,
            child_frame_id,
            local_doc_id,
            iframe_slot,
            generation,
            iframe_url,
            child_dom,
            allow_scripts,
            classic_scripts,
            module_entries,
            import_map,
            limits,
            fetch_cache,
            storage_store,
            pending_fetch_meta,
        );
        return;
    }

    finalize_cross_origin_grandchild(
        frame,
        parent_frame_id,
        child_frame_id,
        local_doc_id,
        iframe_slot,
        generation,
        iframe_url,
        &child_origin,
        opaque_origin,
        allow_scripts,
        epoch,
        child_dom,
        classic_scripts,
        module_entries,
        import_map,
        limits,
        fetch_cache,
        storage_store,
        pending_fetch_meta,
    );
}

#[allow(clippy::too_many_arguments)]
fn finalize_same_origin_grandchild(
    frame: &mut FrameState,
    parent_frame_id: u64,
    child_frame_id: u64,
    local_doc_id: u32,
    iframe_slot: u32,
    generation: u32,
    iframe_url: &str,
    child_dom: SlabDom,
    allow_scripts: bool,
    mut classic_scripts: Vec<String>,
    module_entries: Vec<(String, String)>,
    import_map: ImportMap,
    limits: JsLimits,
    fetch_cache: &Arc<FetchCacheMap>,
    storage_store: &mut HashMap<(String, String), HashMap<String, String>>,
    pending_fetch_meta: &mut PendingFetchMetaMap,
) {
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
        let import_map = Arc::new(import_map);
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
    outbound.push(super::agent_pool::CrossAgentMessage::FrameLoaded {
        parent_frame_id,
        child_frame_id,
        iframe_slot,
        generation,
    });
    drain_agent_messages(
        frame,
        &mut outbound,
        limits,
        fetch_cache,
        storage_store,
        pending_fetch_meta,
    );
}

#[allow(clippy::too_many_arguments)]
fn finalize_cross_origin_grandchild(
    frame: &mut FrameState,
    parent_frame_id: u64,
    child_frame_id: u64,
    local_doc_id: u32,
    iframe_slot: u32,
    generation: u32,
    iframe_url: &str,
    child_origin: &str,
    opaque_origin: bool,
    allow_scripts: bool,
    epoch: u64,
    child_dom: SlabDom,
    classic_scripts: Vec<String>,
    module_entries: Vec<(String, String)>,
    import_map: ImportMap,
    limits: JsLimits,
    fetch_cache: &Arc<FetchCacheMap>,
    storage_store: &mut HashMap<(String, String), HashMap<String, String>>,
    pending_fetch_meta: &mut PendingFetchMetaMap,
) {
    let parent_key = frame.agent_pool.key_for_frame(parent_frame_id).cloned();
    frame.frame_tree.detach_local_doc(child_frame_id);
    let key = if opaque_origin {
        AgentKey::Opaque(child_frame_id)
    } else {
        AgentKey::Origin(child_origin.to_owned())
    };
    let doc = HostedAgentDoc {
        frame_id: child_frame_id,
        doc_id: Some(local_doc_id),
        iframe_slot,
        generation,
        url: iframe_url.to_owned(),
        origin: child_origin.to_owned(),
        opaque_origin,
        allow_scripts,
        epoch,
        dom: child_dom,
        scroll_x: 0.0,
        scroll_y: 0.0,
        session_storage: HashMap::new(),
        pending_cookie_writes: Vec::new(),
        module_sources: Arc::new(HashMap::new()),
        import_map: Arc::new(import_map),
    };
    let Ok(spawned_new) = frame.agent_pool.attach_doc(key.clone(), doc) else {
        return;
    };
    if spawned_new && !opaque_origin && child_origin != "null" {
        let top_site = schemeful_site(&frame.url);
        let seeded = storage_store
            .get(&(top_site, child_origin.to_owned()))
            .cloned()
            .unwrap_or_default();
        if let Some(agent) = frame.agent_pool.get_agent_mut(&key) {
            agent.local_storage = seeded;
        }
    }
    let mut outbound = Vec::new();
    if allow_scripts {
        run_child_agent_initial_scripts(
            frame,
            &key,
            child_frame_id,
            local_doc_id,
            generation,
            iframe_url,
            child_origin,
            opaque_origin,
            spawned_new,
            classic_scripts,
            module_entries,
            limits,
            fetch_cache,
            Arc::new(ImportMap::default()),
            storage_store,
            pending_fetch_meta,
            &mut outbound,
        );
    }
    if !allow_scripts || spawned_new || parent_key.as_ref() != Some(&key) {
        outbound.push(super::agent_pool::CrossAgentMessage::FrameLoaded {
            parent_frame_id,
            child_frame_id,
            iframe_slot,
            generation,
        });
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

/// Compute `(doc_count, digest)` for [`AgentPool`] documents so dynamic subresource
/// scanning detects mutations inside cross-origin agent documents (including detached `new Image()`).
pub(super) fn agent_pool_scan_digest(pool: &mut AgentPool) -> (usize, u64) {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut doc_count = 0usize;
    let mut digest = 0u64;
    for (_key, agent) in pool.iter_mut() {
        for doc in agent.docs.values() {
            doc_count = doc_count.saturating_add(1);
            let mut h = DefaultHasher::new();
            (
                doc.frame_id,
                doc.generation,
                doc.dom.mutation_epoch(),
                doc.url.as_str(),
            )
                .hash(&mut h);
            digest = digest.wrapping_add(h.finish());
        }
    }
    (doc_count, digest)
}

/// Discover `<iframe src>`, `<iframe srcdoc>`, `<script src>`, and `<img src>` (including
/// detached `new Image()` elements) inside hosted cross-origin agent documents.
pub(super) fn collect_agent_iframe_hints(
    pool: &mut AgentPool,
    parent_url: &str,
    seen_subresource_urls: &mut HashSet<String>,
    pending_tick_subresources: &[WireSubresourceHint],
    newly_found: &mut Vec<WireSubresourceHint>,
) -> Vec<PendingAgentSrcdoc> {
    let mut nested_docs = Vec::new();
    let mut nested_srcdocs = Vec::new();
    let mut agent_scripts = Vec::new();
    let mut agent_images = Vec::new();
    for (_key, agent) in pool.iter_mut() {
        for doc in agent.docs.values() {
            collect_doc_subresource_hints(
                doc,
                seen_subresource_urls,
                &mut agent_images,
                &mut agent_scripts,
                &mut nested_srcdocs,
                &mut nested_docs,
            );
        }
    }
    for (key, resolved, origin) in agent_images {
        if seen_subresource_urls.insert(key) {
            let mut hint = WireSubresourceHint::get(WireSubresourceKind::Image, resolved);
            hint.request_origin = Some(origin);
            newly_found.push(hint);
        }
    }
    for (key, resolved, origin) in agent_scripts {
        if seen_subresource_urls.insert(key) {
            let mut hint = WireSubresourceHint::get(WireSubresourceKind::Script, resolved);
            hint.request_origin = Some(origin);
            newly_found.push(hint);
        }
    }
    for (resolved, origin) in nested_docs {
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
            let mut hint = WireSubresourceHint::get(WireSubresourceKind::Document, resolved);
            hint.request_origin = Some(origin);
            newly_found.push(hint);
        }
    }
    nested_srcdocs
}

fn collect_doc_subresource_hints(
    doc: &HostedAgentDoc,
    seen_subresource_urls: &HashSet<String>,
    agent_images: &mut Vec<(String, String, String)>,
    agent_scripts: &mut Vec<(String, String, String)>,
    nested_srcdocs: &mut Vec<PendingAgentSrcdoc>,
    nested_docs: &mut Vec<(String, String)>,
) {
    for slot in doc.dom.iter_slots() {
        let Some(tag) = slot.tag() else {
            continue;
        };
        if tag.eq_ignore_ascii_case("img") {
            if let Some(src) = slot.attr("src").map(str::trim).filter(|s| !s.is_empty())
                && !is_inline_data_or_blob(src, false)
            {
                let resolved = resolve_url_against_base(&doc.url, src);
                let key = format!(
                    "agent-img:{}:{}:{}:{resolved}",
                    doc.frame_id, slot.slot_index, slot.generation
                );
                agent_images.push((key, resolved, doc.origin.clone()));
            }
            continue;
        }
        if !doc.dom.is_connected(slot.slot_index) {
            continue;
        }
        if tag.eq_ignore_ascii_case("script") && slot.attr("nomodule").is_none() {
            if let Some(src) = slot.attr("src").map(str::trim).filter(|s| !s.is_empty())
                && !is_inline_data_or_blob(src, false)
            {
                let resolved = resolve_url_against_base(&doc.url, src);
                let key = format!(
                    "agent-script:{}:{}:{}:{resolved}",
                    doc.frame_id, slot.slot_index, slot.generation
                );
                agent_scripts.push((key, resolved, doc.origin.clone()));
            }
            continue;
        }
        if !tag.eq_ignore_ascii_case("iframe") {
            continue;
        }
        if let Some(srcdoc) = slot.attr("srcdoc") {
            let key = format!(
                "agent-srcdoc:{}:{}:{}:{}",
                doc.frame_id,
                slot.slot_index,
                slot.generation,
                srcdoc.len()
            );
            if !seen_subresource_urls.contains(&key) {
                nested_srcdocs.push((
                    doc.frame_id,
                    slot.slot_index,
                    slot.generation,
                    doc.url.clone(),
                    doc.origin.clone(),
                    srcdoc.to_owned(),
                    slot.attr("sandbox").map(str::to_owned),
                ));
            }
            continue;
        }
        let Some(src) = slot.attr("src").map(str::trim).filter(|s| !s.is_empty()) else {
            continue;
        };
        if is_inline_data_or_blob(src, true) || src.eq_ignore_ascii_case("about:blank") {
            continue;
        }
        nested_docs.push((resolve_url_against_base(&doc.url, src), doc.origin.clone()));
    }
}

fn is_inline_data_or_blob(src: &str, skip_blob: bool) -> bool {
    let is_data = src
        .get(..5)
        .is_some_and(|p| p.eq_ignore_ascii_case("data:"));
    let is_blob = skip_blob
        && src
            .get(..5)
            .is_some_and(|p| p.eq_ignore_ascii_case("blob:"));
    is_data || is_blob
}

/// Finalize dynamic `<iframe srcdoc="...">` grandchildren inside cross-origin [`OriginAgent`] docs.
#[allow(clippy::too_many_arguments)]
pub(super) fn finalize_agent_srcdoc_iframes(
    frame: &mut FrameState,
    srcdocs: Vec<PendingAgentSrcdoc>,
    limits: JsLimits,
    fetch_cache: &Arc<FetchCacheMap>,
    storage_store: &mut HashMap<(String, String), HashMap<String, String>>,
    pending_fetch_meta: &mut PendingFetchMetaMap,
) {
    for (parent_frame_id, iframe_slot, generation, base_url, parent_origin, srcdoc, sandbox_attr) in
        srcdocs
    {
        let key = format!(
            "agent-srcdoc:{parent_frame_id}:{iframe_slot}:{generation}:{}",
            srcdoc.len()
        );
        if !frame.seen_subresource_urls.insert(key) {
            continue;
        }
        let (opaque_origin, allow_scripts) =
            crate::js::parse_iframe_sandbox_flags(sandbox_attr.as_deref());
        let child_dom = crate::dom::parse_html_chunked(&srcdoc);
        let has_scripts = allow_scripts
            && (!crate::js::collect_script_items(&child_dom).is_empty()
                || crate::js::has_body_onload_attr(&child_dom));
        let (child_frame_id, local_doc_id) =
            frame
                .frame_tree
                .attach_child_under_frame(parent_frame_id, iframe_slot, "");
        let child_origin = if opaque_origin {
            "null".to_owned()
        } else {
            parent_origin.clone()
        };
        let epoch = frame.frame_tree.update_navigation(
            child_frame_id,
            "about:srcdoc",
            &child_origin,
            opaque_origin,
            allow_scripts,
        );
        if !has_scripts || !allow_scripts {
            let mut outbound = vec![super::agent_pool::CrossAgentMessage::FrameLoaded {
                parent_frame_id,
                child_frame_id,
                iframe_slot,
                generation,
            }];
            drain_agent_messages(
                frame,
                &mut outbound,
                limits,
                fetch_cache,
                storage_store,
                pending_fetch_meta,
            );
            continue;
        }
        let manifest = super::bench::collect_ordered_scripts(&child_dom, &base_url);
        let mut classic_scripts = Vec::new();
        let mut module_entries = Vec::new();
        for entry in &manifest.entries {
            match entry {
                super::bench::PendingScriptEntry::InlineClassic(src) => {
                    classic_scripts.push(src.clone());
                }
                super::bench::PendingScriptEntry::InlineModule(src) => {
                    module_entries.push(("about:srcdoc".to_owned(), src.clone()));
                }
                _ => {}
            }
        }
        finalize_cross_origin_grandchild(
            frame,
            parent_frame_id,
            child_frame_id,
            local_doc_id,
            iframe_slot,
            generation,
            "about:srcdoc",
            &child_origin,
            opaque_origin,
            allow_scripts,
            epoch,
            child_dom,
            classic_scripts,
            module_entries,
            manifest.import_map,
            limits,
            fetch_cache,
            storage_store,
            pending_fetch_meta,
        );
    }
}

/// Fire the `load` event on a nested `<iframe>` hosted inside a cross-origin [`OriginAgent`].
#[allow(clippy::too_many_arguments)]
pub(super) fn fire_agent_frame_loaded(
    frame: &mut FrameState,
    parent_frame_id: u64,
    iframe_slot: u32,
    generation: u32,
    limits: JsLimits,
    fetch_cache: &Arc<FetchCacheMap>,
    storage_store: &mut HashMap<(String, String), HashMap<String, String>>,
    pending_fetch_meta: &mut PendingFetchMetaMap,
    queue: &mut Vec<super::agent_pool::CrossAgentMessage>,
) {
    let Some(key) = frame.agent_pool.key_for_frame(parent_frame_id).cloned() else {
        return;
    };
    let parent_tree = frame.frame_tree.clone();
    let child_limits = super::agent_routing::child_agent_limits(limits);
    let raf_mode = frame.js_raf_mode;
    let farbling_seed = frame.js_farbling_seed;
    let module_sources = Arc::clone(&frame.module_sources);
    let mut outcome_opt = None;
    if let Some(agent) = frame.agent_pool.get_agent_mut(&key) {
        let Some((url, origin, opaque)) = agent
            .docs
            .get(&parent_frame_id)
            .map(|d| (d.url.clone(), d.origin.clone(), d.opaque_origin))
        else {
            return;
        };
        let before_ls = agent.local_storage.clone();
        let turn_state = super::agent_routing::take_agent_turn_state(agent, &parent_tree);
        let (returned, outcome, err) = agent.actor.fire_iframe_onload(
            turn_state,
            iframe_slot,
            generation,
            child_limits,
            Some(url),
            Arc::clone(fetch_cache),
            module_sources,
            raf_mode,
            farbling_seed,
        );
        super::agent_routing::restore_agent_turn_state(agent, returned);
        let after_ls = agent.local_storage.clone();
        if let Some(error) = err {
            frame.last_script_error = Some(error.to_string());
        }
        outcome_opt = Some((origin, opaque, outcome, before_ls, after_ls));
    }
    if let Some((origin, opaque, outcome, before_ls, after_ls)) = outcome_opt {
        super::agent_routing::sync_agent_local_storage(
            frame,
            &origin,
            opaque,
            &before_ls,
            &after_ls,
            storage_store,
        );
        super::agent_routing::record_child_outcome(
            frame,
            &origin,
            &outcome,
            pending_fetch_meta,
            queue,
        );
    }
}
