//! Benchmark-mode limits, spec-ordered external/defer/module script execution,
//! event-loop ticking, CSS-selector clicking, and text querying for [`CoreRenderer`].

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use axp_browser_ipc::{
    MAX_BENCH_SUBRESOURCE_HINTS, MAX_SUBRESOURCE_HINTS, RendererToHost, WireSubresourceHint,
    WireSubresourceKind,
};

use crate::dom::{NodeKind, SlabDom};
use crate::error::CoreEngineError;
use crate::js::parse_selector_cached;
use crate::js::{
    ImportMap, JsLimits, JsRealmActor, parse_dynamic_module_imports, parse_static_module_imports,
};

/// Maximum total external module scripts queued while expanding an ES module graph.
pub(super) const MAX_MODULE_GRAPH_SCRIPTS: usize = 256;

use super::bench_subresources::{
    discover_dynamic_dom_subresources, find_selector_text, is_modulepreload_rel,
    push_inline_data_script, record_turn_subresource_hints, restore_turn_state, take_turn_state,
};
use super::frame_state::{
    FetchCacheMap, FrameState, apply_turn_side_effects, diff_local_storage, normalized_origin,
};
use super::renderer::CoreRenderer;
use super::subresource_ingest::resolve_url_against_base;

/// Classification of a `<script>` element for spec-ordered execution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum PendingScriptEntry {
    /// Inline `<script type="importmap">` JSON payload.
    ImportMap(String),
    /// Inline classic JavaScript `<script>`.
    InlineClassic(String),
    /// External classic `<script src="...">` without `defer`.
    ExternalClassic {
        raw_url: String,
        resolved_url: String,
    },
    /// External classic `<script src="..." defer>`.
    ExternalDefer {
        raw_url: String,
        resolved_url: String,
    },
    /// Inline `<script type="module">`.
    InlineModule(String),
    /// External `<script type="module" src="...">`.
    ExternalModule {
        raw_url: String,
        resolved_url: String,
    },
}

/// Ordered script manifest discovered while parsing a document.
#[derive(Debug, Default)]
pub(super) struct ScriptManifest {
    pub(super) entries: Vec<PendingScriptEntry>,
    pub(super) external_urls: HashSet<String>,
    pub(super) module_urls: HashSet<String>,
    pub(super) import_map: ImportMap,
    pub(super) has_external: bool,
    pub(super) has_module_deps: bool,
}

fn collect_modulepreload_link(
    manifest: &mut ScriptManifest,
    slot: &crate::dom::NodeSlot,
    base_url: &str,
) {
    if let Some(href) = slot.attr("href").map(str::trim).filter(|s| !s.is_empty())
        && !href
            .get(..5)
            .is_some_and(|p| p.eq_ignore_ascii_case("data:"))
        && manifest.module_urls.len() < MAX_MODULE_GRAPH_SCRIPTS
    {
        manifest
            .module_urls
            .insert(resolve_url_against_base(base_url, href));
    }
}

/// Collect all `<script>` elements in document tree order, separating inline,
/// external classic, `defer`, `module`, and `importmap` scripts.
pub(super) fn collect_ordered_scripts(dom: &SlabDom, base_url: &str) -> ScriptManifest {
    let mut manifest = ScriptManifest::default();
    let mut stack = vec![dom.document_slot()];
    let mut visited = 0usize;
    while let Some(idx) = stack.pop() {
        if visited >= 65_536 {
            break;
        }
        let Some(slot) = dom.get(idx) else {
            continue;
        };
        visited = visited.saturating_add(1);
        if slot.tag().is_some_and(|t| t.eq_ignore_ascii_case("link"))
            && is_modulepreload_rel(slot.attr("rel"))
        {
            collect_modulepreload_link(&mut manifest, slot, base_url);
            continue;
        }
        if slot.tag().is_some_and(|t| t.eq_ignore_ascii_case("script")) {
            let raw_type = slot.attr("type").map(str::trim).unwrap_or("");
            let is_module = raw_type.eq_ignore_ascii_case("module");
            let is_importmap = raw_type.eq_ignore_ascii_case("importmap");
            let is_classic = is_classic_script_type(raw_type);
            let is_defer = slot.attr("defer").is_some();
            if is_classic && slot.attr("nomodule").is_some() {
                continue;
            }

            if let Some(src) = slot.attr("src").map(str::trim).filter(|s| !s.is_empty()) {
                if src
                    .get(..5)
                    .is_some_and(|p| p.eq_ignore_ascii_case("data:"))
                {
                    push_inline_data_script(&mut manifest, base_url, src, is_module, is_classic);
                    continue;
                }
                let resolved_url = resolve_url_against_base(base_url, src);
                if is_module {
                    manifest.has_external = true;
                    manifest.has_module_deps = true;
                    manifest.external_urls.insert(resolved_url.clone());
                    manifest.module_urls.insert(resolved_url.clone());
                    let raw_url = src.to_owned();
                    manifest.entries.push(PendingScriptEntry::ExternalModule {
                        raw_url,
                        resolved_url,
                    });
                } else if is_classic {
                    manifest.has_external = true;
                    manifest.external_urls.insert(resolved_url.clone());
                    let raw_url = src.to_owned();
                    let entry = if is_defer {
                        PendingScriptEntry::ExternalDefer {
                            raw_url,
                            resolved_url,
                        }
                    } else {
                        PendingScriptEntry::ExternalClassic {
                            raw_url,
                            resolved_url,
                        }
                    };
                    manifest.entries.push(entry);
                }
                continue;
            }

            let text = dom.text_content(idx);
            if text.trim().is_empty() {
                continue;
            }
            if is_importmap {
                let _ = manifest
                    .import_map
                    .merge_json_with_base(&text, Some(base_url));
                manifest.entries.push(PendingScriptEntry::ImportMap(text));
            } else if is_module {
                collect_inline_module_deps(&mut manifest, base_url, &text);
                manifest
                    .entries
                    .push(PendingScriptEntry::InlineModule(text));
            } else if is_classic {
                manifest
                    .entries
                    .push(PendingScriptEntry::InlineClassic(text));
            }
            continue;
        }
        if matches!(slot.kind, NodeKind::Element { .. } | NodeKind::Document)
            && !slot
                .tag()
                .is_some_and(|t| t.eq_ignore_ascii_case("template"))
        {
            for &child in slot.children.iter().rev() {
                stack.push(child);
            }
        }
    }
    manifest
}

pub(super) fn collect_inline_module_deps(
    manifest: &mut ScriptManifest,
    base_url: &str,
    source: &str,
) {
    for spec in parse_static_module_imports(source) {
        if manifest.module_urls.len() >= MAX_MODULE_GRAPH_SCRIPTS {
            return;
        }
        if let Some(resolved) = manifest.import_map.resolve(&spec, Some(base_url)) {
            manifest.external_urls.insert(resolved.clone());
            manifest.module_urls.insert(resolved);
            manifest.has_external = true;
            manifest.has_module_deps = true;
        }
    }
    for spec in parse_dynamic_module_imports(source) {
        if manifest.module_urls.len() >= MAX_MODULE_GRAPH_SCRIPTS {
            return;
        }
        if let Some(resolved) = manifest.import_map.resolve(&spec, Some(base_url)) {
            manifest.module_urls.insert(resolved);
        }
    }
}

fn is_classic_script_type(raw_type: &str) -> bool {
    raw_type.is_empty()
        || raw_type.eq_ignore_ascii_case("text/javascript")
        || raw_type.eq_ignore_ascii_case("application/javascript")
        || raw_type.eq_ignore_ascii_case("text/ecmascript")
        || raw_type.eq_ignore_ascii_case("application/ecmascript")
}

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
        if frame.pending_tick_subresources.len() >= max_hints {
            break;
        }
        if frame.seen_subresource_urls.insert(resolved.clone()) {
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
            pending_timers,
            pending_raf,
            next_due_ms,
            pending_fetches,
            settled_fetch_ids,
            missing_modules,
        ) = if frame.js_actor.is_some() {
            let origin = normalized_origin(&frame.url);
            let local_storage = self.local_storage_by_origin.entry(origin).or_default();
            let turn_state = take_turn_state(frame, local_storage);
            let url = frame.url.clone();
            let raf_mode = frame.js_raf_mode;
            let farbling_seed = frame.js_farbling_seed;
            let module_sources = Arc::clone(&frame.module_sources);
            let fetch_cache = Arc::clone(&self.fetch_cache);
            let (returned, tick, err) = match frame.js_actor.as_mut() {
                Some(actor) => actor.tick_frame(
                    turn_state,
                    advance_ms,
                    run_raf,
                    limits,
                    Some(url),
                    fetch_cache,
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
            )
        } else {
            (0, 0, None, Vec::new(), Vec::new(), Vec::new())
        };

        super::bench_subresources::append_missing_module_hints(frame, &missing_modules, max_hints);
        discover_dynamic_dom_subresources(frame, max_hints);
        super::frame_state::append_pending_fetch_hints(
            &mut frame.pending_tick_subresources,
            &pending_fetches,
        );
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
        let mutation_seq = frame.mutation_seq;
        let last_script_error = frame.last_script_error.clone();
        let default_origin = normalized_origin(&frame.url);
        if !settled_fetch_ids.is_empty() {
            Arc::make_mut(&mut self.fetch_cache).drop_settled_ids(&settled_fetch_ids);
        }
        for pf in &pending_fetches {
            let req_origin = pf
                .request_origin
                .clone()
                .unwrap_or_else(|| default_origin.clone());
            self.pending_fetch_meta.insert(
                pf.request_id,
                (pf.cache_mode, pf.headers.clone(), req_origin),
            );
        }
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
        })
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
        let origin = normalized_origin(&frame.url);
        let local_storage = self.local_storage_by_origin.entry(origin).or_default();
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
        if let Some(hit) = QUERY_TEXT_CACHE.with(|cache| {
            cache
                .borrow()
                .get(&(frame_id, selector.to_owned()))
                .filter(|entry| {
                    entry.frame_addr == frame_addr
                        && entry.document_epoch == doc_epoch
                        && entry.root_epoch == root_epoch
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
        let (found, text) = find_selector_text(&frame.dom, &list);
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
        let origin = normalized_origin(&frame.url);
        let local_storage = self.local_storage_by_origin.entry(origin).or_default();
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
    let mut classic_phase = Vec::new();
    let mut defer_phase = Vec::new();
    let mut module_phase = Vec::new();

    for entry in entries {
        match entry {
            PendingScriptEntry::ImportMap(_) => {}
            PendingScriptEntry::InlineClassic(src) => {
                classic_phase.push(src.clone());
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
                    if matches!(entry, PendingScriptEntry::ExternalClassic { .. }) {
                        classic_phase.push(code.clone());
                    } else {
                        defer_phase.push(code.clone());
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

    let mut classic_scripts: Vec<String> = classic_phase.into_iter().chain(defer_phase).collect();
    if classic_scripts.len() > 1 {
        let combined = classic_scripts.join("\n;\n");
        eval_classic_step(
            frame,
            &combined,
            limits,
            max_hints,
            fetch_cache,
            local_storage,
        );
    } else if let Some(src) = classic_scripts.pop() {
        eval_classic_step(frame, &src, limits, max_hints, fetch_cache, local_storage);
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

fn eval_classic_step(
    frame: &mut FrameState,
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
    let (returned, result) = actor.eval_script(
        turn_state,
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
    match result {
        Ok(outcome) => finish_turn_outcome(frame, &outcome, max_hints),
        Err(err) => frame.last_script_error = Some(err.to_string()),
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
    url: String,
    found: bool,
    text: Option<String>,
}
thread_local! { static QUERY_TEXT_CACHE: RefCell<HashMap<(u64, String), QueryTextCacheEntry>> = RefCell::new(HashMap::new()); }
fn finish_turn_outcome(
    frame: &mut FrameState,
    outcome: &crate::js::JsRunOutcome,
    max_hints: usize,
) {
    apply_turn_side_effects(frame, outcome);
    record_turn_subresource_hints(frame, outcome, max_hints);
}
