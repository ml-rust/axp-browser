//! Benchmark-mode limits, spec-ordered external/defer/module script execution,
//! event-loop ticking, CSS-selector clicking, and text querying for [`CoreRenderer`].

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;

use axp_browser_ipc::{
    MAX_BENCH_SUBRESOURCE_HINTS, MAX_SUBRESOURCE_HINTS, RendererToHost, WireSubresourceHint,
    WireSubresourceKind,
};

use crate::error::CoreEngineError;
use crate::js::parse_selector_cached;
use crate::js::{
    JsLimits, JsRealmActor, parse_dynamic_module_imports, parse_static_module_imports,
};

use super::bench_subresources::{
    discover_dynamic_dom_subresources, find_selector_text, record_turn_subresource_hints,
    restore_turn_state, take_turn_state,
};
use super::frame_state::{
    FetchCacheMap, FrameState, apply_turn_side_effects, diff_local_storage, normalized_origin,
};
use super::renderer::CoreRenderer;
pub(super) use super::script_manifest::{
    ClassicScriptRun, MAX_MODULE_GRAPH_SCRIPTS, PendingScriptEntry, ScriptManifest,
    build_paused_script_entries, collect_inline_module_deps, collect_ordered_scripts,
    collect_written_external_scripts, find_external_script_slot, find_inline_classic_script_slot,
};
use super::subresource_ingest::resolve_url_against_base;

/// Check whether `url` (raw or resolved) is part of `frame.pending_script_order`.
pub(super) fn is_tracked_script_url(frame: &FrameState, raw_or_resolved: &str) -> bool {
    let resolved = resolve_url_against_base(&frame.url, raw_or_resolved);
    frame.pending_script_order.iter().any(|entry| match entry {
        PendingScriptEntry::ExternalClassic {
            raw_url,
            resolved_url,
        }
        | PendingScriptEntry::ExternalDefer {
            raw_url,
            resolved_url,
        }
        | PendingScriptEntry::ExternalModule {
            raw_url,
            resolved_url,
        } => raw_url == raw_or_resolved || resolved_url == &resolved,
        _ => false,
    })
}

/// Extract static and dynamic ES module imports from `source`, resolve against `module_url`,
/// and queue any un-fetched URLs into `frame.pending_script_urls` and
/// `frame.pending_tick_subresources`, bounded by [`MAX_MODULE_GRAPH_SCRIPTS`].
pub(super) fn queue_module_static_imports(
    frame: &mut FrameState,
    module_url: &str,
    source: &str,
    max_hints: usize,
) {
    let mut specifiers = parse_static_module_imports(source);
    let static_count = specifiers.len();
    for dyn_spec in parse_dynamic_module_imports(source) {
        if !specifiers.contains(&dyn_spec) {
            specifiers.push(dyn_spec);
        }
    }
    for (idx, spec) in specifiers.into_iter().enumerate() {
        if frame.module_script_urls.len() >= MAX_MODULE_GRAPH_SCRIPTS {
            break;
        }
        let Some(resolved) = frame.import_map.resolve(&spec, Some(module_url)) else {
            continue;
        };
        if frame.module_sources.contains_key(&resolved)
            || frame.pending_script_urls.contains(&resolved)
        {
            continue;
        }
        if frame.seen_subresource_urls.contains(&resolved) {
            if idx < static_count && !frame.failed_script_urls.contains(&resolved) {
                // Already queued/in-flight (e.g. via <link rel="modulepreload">):
                // do not duplicate the network hint, but wait for it before evaluating.
                frame.module_script_urls.insert(resolved.clone());
                frame.pending_script_urls.insert(resolved);
            }
            continue;
        }
        if frame.pending_tick_subresources.len() >= max_hints {
            break;
        }
        frame.seen_subresource_urls.insert(resolved.clone());
        frame.module_script_urls.insert(resolved.clone());
        if idx < static_count {
            frame.pending_script_urls.insert(resolved.clone());
        }
        frame
            .pending_tick_subresources
            .push(WireSubresourceHint::get(
                WireSubresourceKind::Script,
                resolved,
            ));
    }
}

impl CoreRenderer {
    /// Return the active [`JsLimits`] respecting opt-in benchmark mode and JIT policy.
    pub(super) fn active_js_limits(&self) -> JsLimits {
        let mut limits = if self.bench_mode {
            JsLimits::benchmark()
        } else {
            JsLimits::default()
        };
        limits.allow_jit = self.allow_jit;
        limits
    }

    /// Return the active per-round subresource hint cap respecting opt-in benchmark mode.
    pub(super) fn max_subresource_hints(&self) -> usize {
        if self.bench_mode {
            MAX_BENCH_SUBRESOURCE_HINTS
        } else {
            MAX_SUBRESOURCE_HINTS
        }
    }

    /// Toggle opt-in benchmark mode for subsequent script executions and subresource rounds.
    pub(super) fn set_bench_mode(&mut self, enabled: bool) -> RendererToHost {
        self.bench_mode = enabled;
        RendererToHost::BenchModeAck { enabled }
    }

    /// Advance a frame's event loop, draining due timers and one `rAF` wave.
    #[cfg(test)]
    pub(super) fn tick_frame(
        &mut self,
        frame_id: u64,
        advance_ms: u64,
    ) -> Result<RendererToHost, CoreEngineError> {
        self.tick_frame_with_raf(frame_id, advance_ms, true)
    }

    /// Advance a frame's event loop, draining due timers and optionally one `rAF` wave.
    pub(super) fn tick_frame_with_raf(
        &mut self,
        frame_id: u64,
        advance_ms: u64,
        run_raf: bool,
    ) -> Result<RendererToHost, CoreEngineError> {
        let limits = self.active_js_limits();
        let max_hints = self.max_subresource_hints();
        let frame = self
            .frames
            .get_mut(&frame_id)
            .ok_or(CoreEngineError::UnknownFrame(frame_id))?;

        let (
            mut pending_timers,
            mut pending_raf,
            mut next_due_ms,
            pending_fetches,
            settled_fetch_ids,
            missing_modules,
            mut outbound_agent_messages,
        ) = run_top_agent_tick(
            frame,
            advance_ms,
            run_raf,
            limits,
            &self.fetch_cache,
            &mut self.local_storage_by_origin,
        );

        if !outbound_agent_messages.is_empty() {
            super::agent_routing::drain_agent_messages(
                frame,
                &mut outbound_agent_messages,
                limits,
                &self.fetch_cache,
                &mut self.local_storage_by_origin,
                &mut self.pending_fetch_meta,
            );
        }
        let (agent_timers, agent_raf, agent_due) = super::agent_routing::tick_agent_pool(
            frame,
            advance_ms,
            run_raf,
            limits,
            &self.fetch_cache,
            &mut self.local_storage_by_origin,
            &mut self.pending_fetch_meta,
        );
        pending_timers = pending_timers.saturating_add(agent_timers);
        pending_raf = pending_raf.saturating_add(agent_raf);
        if let Some(due) = agent_due {
            next_due_ms = Some(next_due_ms.map_or(due, |cur| cur.min(due)));
        }

        super::bench_subresources::append_missing_module_hints(frame, &missing_modules, max_hints);
        let agent_srcdocs = discover_dynamic_dom_subresources(frame, max_hints);
        if !agent_srcdocs.is_empty() {
            super::agent_routing::finalize_agent_srcdoc_iframes(
                frame,
                agent_srcdocs,
                limits,
                &self.fetch_cache,
                &mut self.local_storage_by_origin,
                &mut self.pending_fetch_meta,
            );
        }
        let has_ready_iframes = frame
            .pending_iframes
            .values()
            .any(|p| p.pending_script_urls.is_empty());
        super::frame_state::append_pending_fetch_hints(
            &mut frame.pending_tick_subresources,
            &pending_fetches,
        );
        if has_ready_iframes {
            let _ = self.try_finalize_pending_iframes(frame_id);
        }
        self.build_tick_frame_result(
            frame_id,
            max_hints,
            pending_timers,
            pending_raf,
            next_due_ms,
            &pending_fetches,
            &settled_fetch_ids,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn build_tick_frame_result(
        &mut self,
        frame_id: u64,
        max_hints: usize,
        pending_timers: u32,
        pending_raf: u32,
        next_due_ms: Option<u64>,
        pending_fetches: &[crate::js::JsPendingFetch],
        settled_fetch_ids: &[u64],
    ) -> Result<RendererToHost, CoreEngineError> {
        let frame = self
            .frames
            .get_mut(&frame_id)
            .ok_or(CoreEngineError::UnknownFrame(frame_id))?;
        let pending_subresources = super::frame_state::drain_subresource_hints(
            &mut frame.pending_tick_subresources,
            max_hints,
        );
        let next_due_ms = if !frame.pending_tick_subresources.is_empty() {
            Some(0)
        } else {
            next_due_ms
        };
        let (navigate_url, navigate_replace) = take_pending_nav(frame, true);
        let cancelled_fetch_ids = std::mem::take(&mut frame.pending_cancelled_fetch_ids);
        let cookie_writes = std::mem::take(&mut frame.pending_cookie_writes);
        let child_storage_writes = std::mem::take(&mut frame.pending_child_storage_writes);
        let outbound_cross_process_messages =
            std::mem::take(&mut frame.pending_cross_process_messages);
        let idb_ops = {
            let n = frame
                .pending_idb_ops
                .len()
                .min(axp_browser_ipc::MAX_IDB_OPS_PER_REPLY);
            frame.pending_idb_ops.drain(..n).collect()
        };
        let realtime_commands = {
            let n = frame
                .pending_realtime_commands
                .len()
                .min(axp_browser_ipc::MAX_REALTIME_COMMANDS_PER_TICK);
            frame.pending_realtime_commands.drain(..n).collect()
        };
        let mutation_seq = frame.mutation_seq;
        let last_script_error = frame.last_script_error.clone();
        let default_origin = normalized_origin(&frame.url);
        self.record_tick_fetch_meta(&default_origin, pending_fetches, settled_fetch_ids);
        Ok(RendererToHost::TickFrameResult {
            frame_id,
            pending_subresources,
            pending_timers,
            pending_raf,
            mutation_seq,
            next_due_ms,
            last_script_error,
            navigate_url,
            navigate_replace,
            cancelled_fetch_ids,
            cookie_writes,
            child_storage_writes,
            outbound_cross_process_messages,
            realtime_commands,
            idb_ops,
        })
    }

    fn record_tick_fetch_meta(
        &mut self,
        default_origin: &str,
        pending_fetches: &[crate::js::JsPendingFetch],
        settled_fetch_ids: &[u64],
    ) {
        if !settled_fetch_ids.is_empty() {
            Arc::make_mut(&mut self.fetch_cache).drop_settled_ids(settled_fetch_ids);
        }
        for pf in pending_fetches {
            let req_origin = pf
                .request_origin
                .clone()
                .unwrap_or_else(|| default_origin.to_owned());
            self.pending_fetch_meta.insert(
                pf.request_id,
                (pf.cache_mode, pf.headers.clone(), req_origin),
            );
        }
    }

    /// Click the first element matching CSS `selector`, running inline `onclick` and `"click"`.
    pub(super) fn click_selector(
        &mut self,
        frame_id: u64,
        selector: &str,
    ) -> Result<RendererToHost, CoreEngineError> {
        let limits = self.active_js_limits();
        let max_hints = self.max_subresource_hints();
        let frame = self
            .frames
            .get_mut(&frame_id)
            .ok_or(CoreEngineError::UnknownFrame(frame_id))?;
        frame.pending_navigation = None;
        let key = (
            super::frame_state::schemeful_site(&frame.url),
            normalized_origin(&frame.url),
        );
        let local_storage = self.local_storage_by_origin.entry(key).or_default();
        let turn_state = take_turn_state(frame, local_storage);
        let url = frame.url.clone();
        let epoch = frame.document_epoch;
        let raf_mode = frame.js_raf_mode;
        let farbling_seed = frame.js_farbling_seed;
        let module_sources = Arc::clone(&frame.module_sources);
        let fetch_cache = Arc::clone(&self.fetch_cache);
        let actor = frame
            .js_actor
            .get_or_insert_with(|| JsRealmActor::new(epoch));
        let (returned, outcome, clicked, err) = actor.click_selector(
            turn_state,
            selector.to_owned(),
            limits,
            Some(url),
            fetch_cache,
            module_sources,
            raf_mode,
            farbling_seed,
        );
        restore_turn_state(frame, local_storage, returned);
        if let Some(error) = err {
            frame.last_script_error = Some(error.to_string());
        }
        finish_turn_outcome(frame, &outcome, max_hints);
        discover_dynamic_dom_subresources(frame, max_hints);
        let (navigate_url, navigate_replace) = take_pending_nav(frame, true);
        Ok(RendererToHost::ClickSelectorResult {
            clicked,
            last_script_error: frame.last_script_error.clone(),
            navigate_url,
            navigate_replace,
        })
    }

    /// Query the trimmed `textContent` of the first element matching CSS `selector`.
    pub(super) fn query_selector_text(
        &self,
        frame_id: u64,
        selector: &str,
    ) -> Result<RendererToHost, CoreEngineError> {
        let frame = self
            .frames
            .get(&frame_id)
            .ok_or(CoreEngineError::UnknownFrame(frame_id))?;
        let frame_addr = std::ptr::from_ref(frame) as usize;
        let doc_epoch = frame.document_epoch;
        let root_epoch = frame.dom.mutation_epoch();
        let styles_dirty = frame.styles_dirty;
        if let Some(hit) = QUERY_TEXT_CACHE.with(|cache| {
            cache
                .borrow()
                .get(&(frame_id, selector.to_owned()))
                .filter(|entry| {
                    entry.frame_addr == frame_addr
                        && entry.document_epoch == doc_epoch
                        && entry.root_epoch == root_epoch
                        && entry.styles_dirty == styles_dirty
                        && entry.url == frame.url
                })
                .map(|entry| (entry.found, entry.text.clone()))
        }) {
            return Ok(RendererToHost::QuerySelectorTextResult {
                found: hit.0,
                text: hit.1,
            });
        }
        let Ok(list) = parse_selector_cached(selector) else {
            return Ok(RendererToHost::QuerySelectorTextResult {
                found: false,
                text: None,
            });
        };
        let styles = (!styles_dirty).then_some(&frame.styles);
        let (found, text) = find_selector_text(&frame.dom, styles, &list);
        QUERY_TEXT_CACHE.with(|cache| {
            let mut map = cache.borrow_mut();
            let key = (frame_id, selector.to_owned());
            if map.len() >= MAX_QUERY_TEXT_CACHE_ENTRIES && !map.contains_key(&key) {
                map.clear();
            }
            map.insert(
                key,
                QueryTextCacheEntry {
                    frame_addr,
                    document_epoch: doc_epoch,
                    root_epoch,
                    styles_dirty,
                    url: frame.url.clone(),
                    found,
                    text: text.clone(),
                },
            );
        });
        Ok(RendererToHost::QuerySelectorTextResult { found, text })
    }

    /// Execute all pending scripts in spec order once every external script and static
    /// module import has finished fetching, then dispatch `DOMContentLoaded` and `load`.
    pub(super) fn try_finalize_pending_scripts(
        &mut self,
        frame_id: u64,
    ) -> Vec<(String, Option<String>)> {
        let limits = self.active_js_limits();
        let max_hints = self.max_subresource_hints();
        let Some(frame) = self.frames.get_mut(&frame_id) else {
            return Vec::new();
        };
        if frame.lifecycle_dispatched || !frame.pending_script_urls.is_empty() {
            return Vec::new();
        }
        frame.lifecycle_dispatched = true;
        let entries = std::mem::take(&mut frame.pending_script_order);
        if entries.is_empty() {
            return Vec::new();
        }
        let key = (
            super::frame_state::schemeful_site(&frame.url),
            normalized_origin(&frame.url),
        );
        let local_storage = self.local_storage_by_origin.entry(key).or_default();
        let before_storage = local_storage.clone();
        let fetch_cache = Arc::clone(&self.fetch_cache);

        run_ordered_script_phases(
            frame,
            &entries,
            limits,
            max_hints,
            &fetch_cache,
            local_storage,
        );
        discover_dynamic_dom_subresources(frame, max_hints);
        diff_local_storage(&before_storage, local_storage)
    }
}

fn run_ordered_script_phases(
    frame: &mut FrameState,
    entries: &[PendingScriptEntry],
    limits: JsLimits,
    max_hints: usize,
    fetch_cache: &Arc<FetchCacheMap>,
    local_storage: &mut HashMap<String, String>,
) {
    let mut classic_items: Vec<(String, Option<(u32, u32)>)> = Vec::new();
    let mut defer_items: Vec<(String, Option<(u32, u32)>)> = Vec::new();
    let mut module_phase = Vec::new();

    for entry in entries {
        match entry {
            PendingScriptEntry::ImportMap(_) => {}
            PendingScriptEntry::InlineClassic(src) => {
                let slot =
                    find_inline_classic_script_slot(&frame.dom, src, &frame.executed_script_slots);
                classic_items.push((src.clone(), slot));
            }
            PendingScriptEntry::ExternalClassic {
                raw_url,
                resolved_url,
            }
            | PendingScriptEntry::ExternalDefer {
                raw_url,
                resolved_url,
            } => {
                let src = frame
                    .script_sources
                    .get(resolved_url)
                    .or_else(|| frame.script_sources.get(raw_url));
                if let Some(code) = src {
                    let slot = find_external_script_slot(
                        &frame.dom,
                        &frame.url,
                        raw_url,
                        resolved_url,
                        &frame.executed_script_slots,
                    );
                    if slot.is_some()
                        || find_external_script_slot(
                            &frame.dom,
                            &frame.url,
                            raw_url,
                            resolved_url,
                            &std::collections::HashSet::new(),
                        )
                        .is_none()
                    {
                        if matches!(entry, PendingScriptEntry::ExternalClassic { .. }) {
                            classic_items.push((code.clone(), slot));
                        } else {
                            defer_items.push((code.clone(), slot));
                        }
                    }
                }
            }
            PendingScriptEntry::InlineModule(src) => {
                module_phase.push((frame.url.clone(), src.clone()));
            }
            PendingScriptEntry::ExternalModule {
                raw_url,
                resolved_url,
            } => {
                let src = frame
                    .module_sources
                    .get(resolved_url)
                    .or_else(|| frame.module_sources.get(raw_url))
                    .map(|m| m.source.clone());
                if let Some(source) = src {
                    module_phase.push((resolved_url.clone(), source));
                }
            }
        }
    }

    if run_classic_entries_with_write_pause(
        frame,
        classic_items,
        defer_items,
        &module_phase,
        limits,
        max_hints,
        fetch_cache,
        local_storage,
    ) {
        return;
    }
    for (entry_url, source) in module_phase {
        eval_module_step(
            frame,
            &entry_url,
            &source,
            limits,
            max_hints,
            fetch_cache,
            local_storage,
        );
    }
    dispatch_lifecycle_step(frame, limits, max_hints, fetch_cache, local_storage);
}

#[allow(clippy::too_many_arguments)]
fn run_classic_entries_with_write_pause(
    frame: &mut FrameState,
    classic_items: Vec<(String, Option<(u32, u32)>)>,
    defer_items: Vec<(String, Option<(u32, u32)>)>,
    module_phase: &[(String, String)],
    limits: JsLimits,
    max_hints: usize,
    fetch_cache: &Arc<FetchCacheMap>,
    local_storage: &mut HashMap<String, String>,
) -> bool {
    let all_classic: Vec<ClassicScriptRun> = classic_items
        .into_iter()
        .map(|(s, slot)| (s, slot, false))
        .chain(defer_items.into_iter().map(|(s, slot)| (s, slot, true)))
        .collect();
    for idx in 0..all_classic.len() {
        let (ref src, slot, _) = all_classic[idx];
        if let Some(pair) = slot
            && !frame.executed_script_slots.insert(pair)
        {
            continue;
        }
        let written_slots = eval_classic_step(
            frame,
            src,
            slot,
            limits,
            max_hints,
            fetch_cache,
            local_storage,
        );
        let added = collect_written_external_scripts(
            &frame.dom,
            &frame.url,
            &written_slots,
            &frame.executed_script_slots,
        );
        if added.is_empty() {
            continue;
        }
        let mut paused_entries = Vec::new();
        let mut queued_any = false;
        for (raw_url, resolved_url) in added {
            if frame.script_sources.contains_key(&resolved_url)
                || frame.script_sources.contains_key(&raw_url)
            {
                paused_entries.push(PendingScriptEntry::ExternalClassic {
                    raw_url,
                    resolved_url,
                });
                continue;
            }
            if frame.pending_tick_subresources.len() >= max_hints {
                break;
            }
            if frame.seen_subresource_urls.insert(resolved_url.clone())
                || frame.pending_script_urls.contains(&resolved_url)
            {
                if !frame.pending_script_urls.contains(&resolved_url) {
                    frame
                        .pending_tick_subresources
                        .push(WireSubresourceHint::get(
                            WireSubresourceKind::Script,
                            resolved_url.clone(),
                        ));
                }
                frame.pending_script_urls.insert(resolved_url.clone());
                paused_entries.push(PendingScriptEntry::ExternalClassic {
                    raw_url,
                    resolved_url,
                });
                queued_any = true;
            }
        }
        if !paused_entries.is_empty() && queued_any {
            frame.pending_script_order = build_paused_script_entries(
                &frame.dom,
                &frame.url,
                paused_entries,
                &all_classic[idx + 1..],
                module_phase,
                &frame.executed_script_slots,
            );
            frame.lifecycle_dispatched = false;
            return true;
        }
    }
    false
}

fn eval_classic_step(
    frame: &mut FrameState,
    source: &str,
    current_script: Option<(u32, u32)>,
    limits: JsLimits,
    max_hints: usize,
    fetch_cache: &Arc<FetchCacheMap>,
    local_storage: &mut HashMap<String, String>,
) -> Vec<(u32, u32)> {
    let epoch = frame.document_epoch;
    let url = frame.url.clone();
    let raf_mode = frame.js_raf_mode;
    let farbling_seed = frame.js_farbling_seed;
    let module_sources = Arc::clone(&frame.module_sources);
    let import_map = Arc::clone(&frame.import_map);
    let turn_state = take_turn_state(frame, local_storage);
    let actor = frame
        .js_actor
        .get_or_insert_with(|| JsRealmActor::new(epoch));
    let (returned, result) = actor.eval_script_with_current(
        turn_state,
        source.to_owned(),
        current_script,
        limits,
        Some(url),
        Arc::clone(fetch_cache),
        module_sources,
        import_map,
        raf_mode,
        farbling_seed,
    );
    restore_turn_state(frame, local_storage, returned);
    match result {
        Ok(outcome) => {
            finish_turn_outcome(frame, &outcome, max_hints);
            outcome.written_script_slots
        }
        Err(err) => {
            frame.last_script_error = Some(err.to_string());
            Vec::new()
        }
    }
}

fn eval_module_step(
    frame: &mut FrameState,
    entry_url: &str,
    source: &str,
    limits: JsLimits,
    max_hints: usize,
    fetch_cache: &Arc<FetchCacheMap>,
    local_storage: &mut HashMap<String, String>,
) {
    let epoch = frame.document_epoch;
    let url = frame.url.clone();
    let raf_mode = frame.js_raf_mode;
    let farbling_seed = frame.js_farbling_seed;
    let module_sources = Arc::clone(&frame.module_sources);
    let import_map = Arc::clone(&frame.import_map);
    let turn_state = take_turn_state(frame, local_storage);
    let actor = frame
        .js_actor
        .get_or_insert_with(|| JsRealmActor::new(epoch));
    let (returned, outcome, err) = actor.eval_module_graph(
        turn_state,
        entry_url.to_owned(),
        source.to_owned(),
        limits,
        Some(url),
        Arc::clone(fetch_cache),
        module_sources,
        import_map,
        raf_mode,
        farbling_seed,
    );
    restore_turn_state(frame, local_storage, returned);
    if let Some(error) = err {
        frame.last_script_error = Some(error.to_string());
    }
    finish_turn_outcome(frame, &outcome, max_hints);
}

fn dispatch_lifecycle_step(
    frame: &mut FrameState,
    limits: JsLimits,
    max_hints: usize,
    fetch_cache: &Arc<FetchCacheMap>,
    local_storage: &mut HashMap<String, String>,
) {
    let url = frame.url.clone();
    let raf_mode = frame.js_raf_mode;
    let farbling_seed = frame.js_farbling_seed;
    let module_sources = Arc::clone(&frame.module_sources);
    if frame.js_actor.is_none() {
        return;
    }
    let turn_state = take_turn_state(frame, local_storage);
    let Some(actor) = frame.js_actor.as_mut() else {
        return;
    };
    let (returned, outcome, err) = actor.dispatch_lifecycle(
        turn_state,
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
    finish_turn_outcome(frame, &outcome, max_hints);
}

fn take_pending_nav(frame: &mut FrameState, consume: bool) -> (Option<String>, bool) {
    let nav = if consume {
        frame.pending_navigation.take()
    } else {
        frame.pending_navigation.clone()
    };
    nav.map_or((None, false), |(u, r)| (Some(u), r))
}

const MAX_QUERY_TEXT_CACHE_ENTRIES: usize = 64;
struct QueryTextCacheEntry {
    frame_addr: usize,
    document_epoch: u64,
    root_epoch: u64,
    styles_dirty: bool,
    url: String,
    found: bool,
    text: Option<String>,
}
thread_local! { static QUERY_TEXT_CACHE: RefCell<HashMap<(u64, String), QueryTextCacheEntry>> = RefCell::new(HashMap::new()); }
type TopAgentTickResult = (
    u32,
    u32,
    Option<u64>,
    Vec<crate::js::JsPendingFetch>,
    Vec<u64>,
    Vec<String>,
    Vec<super::agent_pool::CrossAgentMessage>,
);

fn run_top_agent_tick(
    frame: &mut FrameState,
    advance_ms: u64,
    run_raf: bool,
    limits: JsLimits,
    fetch_cache: &Arc<FetchCacheMap>,
    local_storage_by_origin: &mut HashMap<(String, String), HashMap<String, String>>,
) -> TopAgentTickResult {
    if frame.js_actor.is_none() {
        return (0, 0, None, Vec::new(), Vec::new(), Vec::new(), Vec::new());
    }
    let key = (
        super::frame_state::schemeful_site(&frame.url),
        normalized_origin(&frame.url),
    );
    let local_storage = local_storage_by_origin.entry(key).or_default();
    let turn_state = take_turn_state(frame, local_storage);
    let url = frame.url.clone();
    let raf_mode = frame.js_raf_mode;
    let farbling_seed = frame.js_farbling_seed;
    let module_sources = Arc::clone(&frame.module_sources);
    let rt_events = std::mem::take(&mut frame.pending_realtime_events);
    if !rt_events.is_empty()
        && let Some(actor) = frame.js_actor.as_mut()
    {
        actor.queue_realtime_events(rt_events);
    }
    let (returned, tick, err) = match frame.js_actor.as_mut() {
        Some(actor) => actor.tick_frame(
            turn_state,
            advance_ms,
            run_raf,
            limits,
            Some(url),
            Arc::clone(fetch_cache),
            module_sources,
            raf_mode,
            farbling_seed,
        ),
        None => (turn_state, Default::default(), None),
    };
    restore_turn_state(frame, local_storage, returned);
    if let Some(error) = err {
        frame.last_script_error = Some(error.to_string());
    }
    apply_turn_side_effects(frame, &tick.outcome);
    (
        tick.pending_timers,
        tick.pending_raf,
        tick.next_due_ms,
        tick.outcome.pending_fetches,
        tick.outcome.settled_fetch_ids,
        tick.outcome.missing_module_urls,
        tick.outcome.outbound_agent_messages,
    )
}

fn finish_turn_outcome(
    frame: &mut FrameState,
    outcome: &crate::js::JsRunOutcome,
    max_hints: usize,
) {
    apply_turn_side_effects(frame, outcome);
    record_turn_subresource_hints(frame, outcome, max_hints);
}
