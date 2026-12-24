//! Cross-origin agent routing, message delivery, ticking, and nested iframe discovery.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

pub(super) use super::agent_nested::{
    collect_agent_iframe_hints, finalize_nested_agent_iframe, match_agent_iframe_slots,
};
use super::agent_pool::{AgentKey, CrossAgentMessage, HostedAgentDoc, OriginAgent};
use super::agent_ports::{
    complete_transferred_ports, deliver_port_message_to_owner, register_outbound_ports,
};
use super::bench_subresources::{restore_turn_state, take_turn_state};
use super::frame_state::{
    FrameState, append_pending_fetch_hints, apply_turn_side_effects, diff_local_storage,
    normalized_origin, schemeful_site,
};
use super::port_table::PortOwner;
use crate::dom::{NodeKind, SlabDom};
use crate::js::{
    ChildFrameDoc, FetchCacheMap, ImportMap, JsLimits, JsPendingFetch, JsRunOutcome, TurnState,
};

const MAX_AGENT_MESSAGE_HOPS: usize = 16;
const MAX_CHILD_AGENT_LOOP_ITERS: u64 = 2_000_000;
const MAX_CHILD_AGENT_TURN_MS: u64 = 250;

/// Compute the serialized origin for a child iframe document.
#[must_use]
pub(super) fn child_origin_for(iframe_url: &str, opaque_origin: bool) -> String {
    if opaque_origin
        || iframe_url
            .trim_start()
            .get(..5)
            .is_some_and(|p| p.eq_ignore_ascii_case("data:"))
    {
        return "null".to_owned();
    }
    normalized_origin(iframe_url)
}

pub(super) fn child_agent_limits(limits: JsLimits) -> JsLimits {
    JsLimits {
        max_loop_iterations: limits.max_loop_iterations.min(MAX_CHILD_AGENT_LOOP_ITERS),
        hard_turn_ceiling_ms: limits.hard_turn_ceiling_ms.min(MAX_CHILD_AGENT_TURN_MS),
        ..limits
    }
}

fn build_agent_local_docs(agent: &OriginAgent) -> HashMap<u64, Option<u32>> {
    let mut local_docs = HashMap::with_capacity(agent.docs.len());
    for (&fid, doc) in &agent.docs {
        let local_id = if fid == agent.primary_frame_id {
            None
        } else {
            doc.doc_id
        };
        local_docs.insert(fid, local_id);
    }
    local_docs
}

pub(super) fn take_agent_turn_state(
    agent: &mut OriginAgent,
    parent_frame_tree: &super::frame_tree::EngineFrameTree,
) -> TurnState {
    let local_docs = build_agent_local_docs(agent);
    let agent_tree = parent_frame_tree.for_agent(&local_docs);
    let primary_fid = agent.primary_frame_id;
    let mut primary_dom = SlabDom::new();
    let mut primary_session = HashMap::new();
    let mut child_frames = HashMap::new();
    for (&fid, doc) in &mut agent.docs {
        if fid == primary_fid {
            primary_dom = std::mem::take(&mut doc.dom);
            primary_session = std::mem::take(&mut doc.session_storage);
        } else if let Some(doc_id) = doc.doc_id {
            child_frames.insert(
                doc_id,
                ChildFrameDoc {
                    dom: std::mem::take(&mut doc.dom),
                    url: doc.url.clone(),
                    generation: doc.generation,
                    loaded: true,
                    write_buf: String::new(),
                    opaque_origin: doc.opaque_origin,
                    allow_scripts: doc.allow_scripts,
                    inherited_origin_url: None,
                },
            );
        }
    }
    TurnState {
        dom: primary_dom,
        local_storage: std::mem::take(&mut agent.local_storage),
        session_storage: primary_session,
        child_frames,
        frame_tree: agent_tree,
    }
}

pub(super) fn restore_agent_turn_state(agent: &mut OriginAgent, returned: TurnState) {
    let primary_fid = agent.primary_frame_id;
    agent.local_storage = returned.local_storage;
    let mut child_frames = returned.child_frames;
    for (&fid, doc) in &mut agent.docs {
        if fid == primary_fid {
            doc.dom = returned.dom.clone();
            doc.session_storage = returned.session_storage.clone();
        } else if let Some(doc_id) = doc.doc_id
            && let Some(cf) = child_frames.remove(&doc_id)
        {
            doc.dom = cf.dom;
        }
    }
}

fn is_javascript_url(url: &str) -> bool {
    url.trim_start()
        .get(..11)
        .is_some_and(|p| p.eq_ignore_ascii_case("javascript:"))
}

fn error_document_dom(message: &str) -> SlabDom {
    let mut dom = SlabDom::new();
    let tag = "body".to_owned();
    let body = dom.alloc_slot(NodeKind::Element { tag }, Vec::new());
    let text = dom.alloc_slot(NodeKind::Text(message.to_owned()), Vec::new());
    dom.append_child(body, text);
    let root = dom.document_slot();
    dom.append_child(root, body);
    dom
}

pub(super) fn record_child_outcome(
    frame: &mut FrameState,
    child_origin: &str,
    outcome: &JsRunOutcome,
    pending_fetch_meta: &mut HashMap<
        u64,
        (crate::js::FetchCacheMode, Vec<(String, String)>, String),
    >,
    outbound_queue: &mut Vec<CrossAgentMessage>,
) {
    for log in &outcome.console_logs {
        if frame.console_logs.len() < 256 {
            frame.console_logs.push(log.clone());
        }
    }
    frame
        .pending_cookie_writes
        .extend(outcome.cookie_writes.iter().cloned());
    let mut fetches: Vec<JsPendingFetch> = outcome.pending_fetches.clone();
    for pf in &mut fetches {
        if pf.request_origin.is_none() {
            pf.request_origin = Some(child_origin.to_owned());
        }
        pending_fetch_meta.insert(
            pf.request_id,
            (
                pf.cache_mode,
                pf.headers.clone(),
                pf.request_origin
                    .clone()
                    .unwrap_or_else(|| child_origin.to_owned()),
            ),
        );
    }
    append_pending_fetch_hints(&mut frame.pending_tick_subresources, &fetches);
    outbound_queue.extend(outcome.outbound_agent_messages.iter().cloned());
}

/// Sync an [`OriginAgent`]'s `localStorage` into the engine's double-keyed store
/// and record `(child_origin, key, value)` diffs for host persistence.
pub(super) fn sync_agent_local_storage(
    frame: &mut FrameState,
    child_origin: &str,
    opaque_origin: bool,
    before: &HashMap<String, String>,
    after: &HashMap<String, String>,
    storage_store: &mut HashMap<(String, String), HashMap<String, String>>,
) {
    if opaque_origin || child_origin == "null" {
        return;
    }
    let key = (schemeful_site(&frame.url), child_origin.to_owned());
    let diffs = diff_local_storage(before, after);
    if !diffs.is_empty() {
        storage_store.insert(key, after.clone());
        for (k, v) in diffs {
            if frame.pending_child_storage_writes.len() < axp_browser_ipc::MAX_LOCAL_STORAGE_WRITES
            {
                frame
                    .pending_child_storage_writes
                    .push((child_origin.to_owned(), k, v));
            }
        }
    }
}

/// Finalize a ready iframe load in either the parent agent (returning `None`) or a dedicated
/// cross-origin / opaque [`OriginAgent`] (returning `Some(())`).
#[allow(clippy::too_many_arguments)]
pub(super) fn finalize_cross_origin_iframe(
    frame: &mut FrameState,
    iframe_slot: u32,
    generation: u32,
    iframe_url: &str,
    opaque_origin: bool,
    allow_scripts: bool,
    classic_scripts: Vec<String>,
    module_entries: Vec<(String, String)>,
    limits: JsLimits,
    fetch_cache: &Arc<FetchCacheMap>,
    import_map: Arc<ImportMap>,
    storage_store: &mut HashMap<(String, String), HashMap<String, String>>,
    pending_fetch_meta: &mut HashMap<
        u64,
        (crate::js::FetchCacheMode, Vec<(String, String)>, String),
    >,
) -> Option<()> {
    let top_origin = normalized_origin(&frame.url);
    let child_origin = child_origin_for(iframe_url, opaque_origin);
    let name = frame
        .dom
        .get(iframe_slot)
        .and_then(|n| n.attr("name"))
        .unwrap_or("")
        .to_owned();
    let (child_frame_id, local_doc_id) =
        frame
            .frame_tree
            .resolve_or_attach_child(None, iframe_slot, &name);
    let epoch = frame.frame_tree.update_navigation(
        child_frame_id,
        iframe_url,
        &child_origin,
        opaque_origin,
        allow_scripts,
    );

    if !opaque_origin && child_origin == top_origin {
        if let Some(dropped_key) = frame.agent_pool.detach_frame(child_frame_id) {
            frame
                .port_table
                .close_agent_ports(&PortOwner::ChildAgent(dropped_key));
        }
        frame
            .frame_tree
            .attach_local_doc(child_frame_id, local_doc_id);
        return None;
    }

    // Cross-origin or opaque iframe: detach from parent's local lookup and host in its own agent.
    frame.frame_tree.detach_local_doc(child_frame_id);
    let child_dom = frame
        .child_frames
        .remove(&iframe_slot)
        .map(|c| c.dom)
        .unwrap_or_default();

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
        import_map: Arc::clone(&import_map),
    };

    let spawned_new = match frame.agent_pool.attach_doc(key.clone(), doc) {
        Ok(is_new) => is_new,
        Err(_) => {
            frame.child_frames.insert(
                iframe_slot,
                ChildFrameDoc {
                    dom: error_document_dom("Agent limit exceeded"),
                    url: iframe_url.to_owned(),
                    generation,
                    loaded: true,
                    write_buf: String::new(),
                    opaque_origin: true,
                    allow_scripts: false,
                    inherited_origin_url: None,
                },
            );
            let mut outbound = vec![CrossAgentMessage::FrameLoaded {
                parent_frame_id: frame.frame_tree.root_frame_id(),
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
            return Some(());
        }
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
                let mut scripts = classic_scripts;
                if scripts.len() > 1 {
                    scripts = vec![scripts.join("\n;\n")];
                }
                agent.actor.run_child_iframe(
                    turn_state,
                    local_doc_id,
                    generation,
                    scripts,
                    module_entries,
                    child_limits,
                    Some(iframe_url.to_owned()),
                    Arc::clone(fetch_cache),
                    module_sources,
                    import_map,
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

    outbound.push(CrossAgentMessage::FrameLoaded {
        parent_frame_id: frame.frame_tree.root_frame_id(),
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
    Some(())
}

/// Drain cross-agent messages in both directions up to [`MAX_AGENT_MESSAGE_HOPS`].
#[allow(clippy::too_many_arguments)]
pub(super) fn drain_agent_messages(
    frame: &mut FrameState,
    initial_messages: &mut Vec<CrossAgentMessage>,
    limits: JsLimits,
    fetch_cache: &Arc<FetchCacheMap>,
    storage_store: &mut HashMap<(String, String), HashMap<String, String>>,
    pending_fetch_meta: &mut HashMap<
        u64,
        (crate::js::FetchCacheMode, Vec<(String, String)>, String),
    >,
) {
    let top_key = (schemeful_site(&frame.url), normalized_origin(&frame.url));
    let mut local_storage = storage_store.remove(&top_key).unwrap_or_default();
    let local_storage = &mut local_storage;
    let mut queue = std::mem::take(initial_messages);
    let mut hops = 0usize;
    while !queue.is_empty() && hops < MAX_AGENT_MESSAGE_HOPS {
        hops = hops.saturating_add(1);
        let batch = std::mem::take(&mut queue);
        for msg in batch {
            match msg {
                CrossAgentMessage::PostMessage {
                    target_frame_id,
                    target_epoch,
                    source_frame_id,
                    source_origin: _,
                    target_origin,
                    payload,
                    port_ids,
                } => {
                    let Some(target_node) = frame.frame_tree.node(target_frame_id) else {
                        continue;
                    };
                    if target_node.closed
                        || (target_epoch != 0 && target_node.epoch != target_epoch)
                    {
                        continue;
                    }
                    let sender_owner = frame
                        .agent_pool
                        .key_for_frame(source_frame_id)
                        .cloned()
                        .map_or(PortOwner::TopAgent, PortOwner::ChildAgent);
                    for &pid in &port_ids {
                        if pid != 0 {
                            frame
                                .port_table
                                .ensure_registered(pid, sender_owner.clone());
                            frame.port_table.begin_transfer(pid);
                        }
                    }
                    // Always stamp source origin from the engine's authoritative frame tree.
                    let auth_source_origin = frame
                        .frame_tree
                        .node(source_frame_id)
                        .map_or_else(|| "null".to_owned(), |n| n.origin.clone());
                    let target_key = frame.agent_pool.key_for_frame(target_frame_id).cloned();
                    let child_origin = target_node.origin.clone();
                    let child_opaque = target_node.opaque_origin;
                    let child_url = target_node.url.clone();
                    let (target_owner, forwarded) = if let Some(key) = target_key {
                        let owner = PortOwner::ChildAgent(key.clone());
                        let parent_tree = frame.frame_tree.clone();
                        let child_limits = child_agent_limits(limits);
                        let module_sources = Arc::clone(&frame.module_sources);
                        let raf_mode = frame.js_raf_mode;
                        let farbling_seed = frame.js_farbling_seed;
                        let mut ls_snap = None;
                        let forwarded = if let Some(agent) = frame.agent_pool.get_agent_mut(&key) {
                            let before_ls = agent.local_storage.clone();
                            let turn_state = take_agent_turn_state(agent, &parent_tree);
                            let (returned, outcome, err) = agent.actor.deliver_remote_message(
                                turn_state,
                                target_frame_id,
                                source_frame_id,
                                auth_source_origin,
                                target_origin,
                                payload,
                                port_ids.clone(),
                                child_limits,
                                Some(child_url),
                                Arc::clone(fetch_cache),
                                module_sources,
                                raf_mode,
                                farbling_seed,
                            );
                            restore_agent_turn_state(agent, returned);
                            ls_snap = Some((before_ls, agent.local_storage.clone()));
                            if let Some(error) = err {
                                frame.last_script_error = Some(error.to_string());
                            }
                            let fwd = register_outbound_ports(
                                &mut frame.port_table,
                                &owner,
                                &outcome.outbound_agent_messages,
                            );
                            record_child_outcome(
                                frame,
                                &child_origin,
                                &outcome,
                                pending_fetch_meta,
                                &mut queue,
                            );
                            fwd
                        } else {
                            HashSet::new()
                        };
                        if let Some((before_ls, after_ls)) = ls_snap {
                            sync_agent_local_storage(
                                frame,
                                &child_origin,
                                child_opaque,
                                &before_ls,
                                &after_ls,
                                storage_store,
                            );
                        }
                        (owner, forwarded)
                    } else if frame.js_actor.is_some() {
                        let owner = PortOwner::TopAgent;
                        let url = frame.url.clone();
                        let raf_mode = frame.js_raf_mode;
                        let farbling_seed = frame.js_farbling_seed;
                        let module_sources = Arc::clone(&frame.module_sources);
                        let turn_state = take_turn_state(frame, local_storage);
                        let forwarded = if let Some(actor) = frame.js_actor.as_mut() {
                            let (returned, outcome, err) = actor.deliver_remote_message(
                                turn_state,
                                target_frame_id,
                                source_frame_id,
                                auth_source_origin,
                                target_origin,
                                payload,
                                port_ids.clone(),
                                limits,
                                Some(url),
                                Arc::clone(fetch_cache),
                                module_sources,
                                raf_mode,
                                farbling_seed,
                            );
                            restore_turn_state(frame, local_storage, returned);
                            if let Some(error) = err {
                                frame.last_script_error = Some(error.to_string());
                            }
                            apply_turn_side_effects(frame, &outcome);
                            let fwd = register_outbound_ports(
                                &mut frame.port_table,
                                &owner,
                                &outcome.outbound_agent_messages,
                            );
                            queue.extend(outcome.outbound_agent_messages.iter().cloned());
                            fwd
                        } else {
                            restore_turn_state(frame, local_storage, turn_state);
                            HashSet::new()
                        };
                        (owner, forwarded)
                    } else {
                        continue;
                    };
                    if !port_ids.is_empty() {
                        complete_transferred_ports(
                            frame,
                            &port_ids,
                            &target_owner,
                            &forwarded,
                            limits,
                            fetch_cache,
                            local_storage,
                            pending_fetch_meta,
                            &mut queue,
                        );
                    }
                }
                CrossAgentMessage::PortMessage {
                    port_id,
                    payload,
                    transferred_port_ids,
                } => {
                    if let Some((target_owner, peer_id, msg_payload, msg_ports)) = frame
                        .port_table
                        .enqueue_for_peer(port_id, payload, transferred_port_ids)
                    {
                        let forwarded = deliver_port_message_to_owner(
                            frame,
                            &target_owner,
                            peer_id,
                            msg_payload,
                            msg_ports.clone(),
                            limits,
                            fetch_cache,
                            local_storage,
                            pending_fetch_meta,
                            &mut queue,
                        );
                        if !msg_ports.is_empty() {
                            complete_transferred_ports(
                                frame,
                                &msg_ports,
                                &target_owner,
                                &forwarded,
                                limits,
                                fetch_cache,
                                local_storage,
                                pending_fetch_meta,
                                &mut queue,
                            );
                        }
                    }
                }
                CrossAgentMessage::Navigate {
                    target_frame_id,
                    url,
                    replace,
                    source_frame_id,
                    source_origin: _,
                } => {
                    let src_origin = frame
                        .frame_tree
                        .node(source_frame_id)
                        .map_or_else(|| "null".to_owned(), |n| n.origin.clone());
                    let dst_origin = frame
                        .frame_tree
                        .node(target_frame_id)
                        .map_or_else(|| "null".to_owned(), |n| n.origin.clone());
                    if is_javascript_url(&url) && (src_origin == "null" || src_origin != dst_origin)
                    {
                        continue;
                    }
                    if target_frame_id == frame.frame_tree.root_frame_id() {
                        frame.pending_navigation = Some((url, replace));
                    }
                }
                CrossAgentMessage::FrameLoaded {
                    parent_frame_id,
                    child_frame_id: _,
                    iframe_slot,
                    generation,
                } => {
                    if parent_frame_id == frame.frame_tree.root_frame_id()
                        && frame.js_actor.is_some()
                    {
                        let url = frame.url.clone();
                        let raf_mode = frame.js_raf_mode;
                        let farbling_seed = frame.js_farbling_seed;
                        let module_sources = Arc::clone(&frame.module_sources);
                        let turn_state = take_turn_state(frame, local_storage);
                        if let Some(actor) = frame.js_actor.as_mut() {
                            let (returned, outcome, err) = actor.fire_iframe_onload(
                                turn_state,
                                iframe_slot,
                                generation,
                                limits,
                                Some(url),
                                Arc::clone(fetch_cache),
                                module_sources,
                                raf_mode,
                                farbling_seed,
                            );
                            restore_turn_state(frame, local_storage, returned);
                            if let Some(error) = err {
                                frame.last_script_error = Some(error.to_string());
                            }
                            apply_turn_side_effects(frame, &outcome);
                            queue.extend(outcome.outbound_agent_messages.iter().cloned());
                        } else {
                            restore_turn_state(frame, local_storage, turn_state);
                        }
                    }
                }
                CrossAgentMessage::Focus { .. }
                | CrossAgentMessage::Blur { .. }
                | CrossAgentMessage::Close { .. } => {}
            }
        }
    }
    storage_store.insert(top_key, std::mem::take(local_storage));
}

/// Tick every live [`OriginAgent`] independently of the parent frame's fuel and drain messages.
#[allow(clippy::too_many_arguments)]
pub(super) fn tick_agent_pool(
    frame: &mut FrameState,
    advance_ms: u64,
    run_raf: bool,
    limits: JsLimits,
    fetch_cache: &Arc<FetchCacheMap>,
    storage_store: &mut HashMap<(String, String), HashMap<String, String>>,
    pending_fetch_meta: &mut HashMap<
        u64,
        (crate::js::FetchCacheMode, Vec<(String, String)>, String),
    >,
) -> (u32, u32, Option<u64>) {
    if frame.agent_pool.agent_count() == 0 {
        return (0, 0, None);
    }
    let child_limits = child_agent_limits(limits);
    let parent_tree = frame.frame_tree.clone();
    let module_sources = Arc::clone(&frame.module_sources);
    let raf_mode = frame.js_raf_mode;
    let farbling_seed = frame.js_farbling_seed;

    let mut total_timers = 0u32;
    let mut total_raf = 0u32;
    let mut min_due: Option<u64> = None;
    let mut pending_outcomes: Vec<(
        String,
        bool,
        JsRunOutcome,
        HashMap<String, String>,
        HashMap<String, String>,
    )> = Vec::new();
    let mut outbound = Vec::new();

    for (_key, agent) in frame.agent_pool.iter_mut() {
        let primary_fid = agent.primary_frame_id;
        let Some((child_url, child_origin, child_opaque)) = agent
            .docs
            .get(&primary_fid)
            .map(|d| (d.url.clone(), d.origin.clone(), d.opaque_origin))
        else {
            continue;
        };
        let before_ls = agent.local_storage.clone();
        let turn_state = take_agent_turn_state(agent, &parent_tree);
        let (returned, tick, _err) = agent.actor.tick_frame(
            turn_state,
            advance_ms,
            run_raf,
            child_limits,
            Some(child_url),
            Arc::clone(fetch_cache),
            Arc::clone(&module_sources),
            raf_mode,
            farbling_seed,
        );
        restore_agent_turn_state(agent, returned);
        let after_ls = agent.local_storage.clone();
        total_timers = total_timers.saturating_add(tick.pending_timers);
        total_raf = total_raf.saturating_add(tick.pending_raf);
        if let Some(due) = tick.next_due_ms {
            min_due = Some(min_due.map_or(due, |cur| cur.min(due)));
        }
        pending_outcomes.push((
            child_origin,
            child_opaque,
            tick.outcome,
            before_ls,
            after_ls,
        ));
    }

    for (child_origin, child_opaque, outcome, before_ls, after_ls) in pending_outcomes {
        sync_agent_local_storage(
            frame,
            &child_origin,
            child_opaque,
            &before_ls,
            &after_ls,
            storage_store,
        );
        record_child_outcome(
            frame,
            &child_origin,
            &outcome,
            pending_fetch_meta,
            &mut outbound,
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
    (total_timers, total_raf, min_due)
}
