//! Completed subresource ingestion (images, stylesheets, scripts, and `fetch()` replies)
//! for [`CoreRenderer`].

use std::sync::Arc;

use axp_browser_ipc::{WireSubresourceHint, WireSubresourceKind};
use url::Url;

use crate::css::{MediaEnv, compute_styles_with_state};
use crate::dom::parse_html_chunked;
use crate::js::{
    ChildFrameDoc, JsFetchResponse, JsRealmActor, ModuleFetchResponse, TurnState,
    parse_static_module_imports,
};
use crate::layout::compute_layout;
use crate::subresource::CompletedSubresource;

use super::bench::{
    PendingScriptEntry, collect_ordered_scripts, is_tracked_script_url, queue_module_static_imports,
};
use super::frame_state::{
    PendingIframeLoad, SubresourceKind, append_external_stylesheet, append_pending_fetch_hints,
    apply_script_to_frame, apply_turn_side_effects, classify_subresource, diff_local_storage,
    is_module_script_url, normalized_origin, parse_fetch_subresource_meta, replay_document_scripts,
    target_frame_id,
};
use super::renderer::CoreRenderer;

impl CoreRenderer {
    pub(super) fn ingest_completed_subresource(
        &mut self,
        completed: CompletedSubresource,
    ) -> Vec<(String, Option<String>)> {
        let kind = classify_subresource(&completed.headers);
        if matches!(kind, Some(SubresourceKind::Fetch)) {
            return self.ingest_fetch_subresource(&completed);
        }
        if !(200..300).contains(&completed.status) {
            return Vec::new();
        }
        match kind {
            Some(SubresourceKind::Image) => {
                self.ingest_image_subresource(&completed);
                Vec::new()
            }
            Some(SubresourceKind::Stylesheet) => {
                self.ingest_stylesheet_subresource(&completed);
                Vec::new()
            }
            Some(SubresourceKind::Script) => self.ingest_script_subresource(&completed),
            Some(SubresourceKind::Document) => self.ingest_document_subresource(&completed),
            Some(SubresourceKind::Fetch) | None => Vec::new(),
        }
    }

    fn ingest_fetch_subresource(
        &mut self,
        completed: &CompletedSubresource,
    ) -> Vec<(String, Option<String>)> {
        let Some(meta) = parse_fetch_subresource_meta(&completed.headers) else {
            return Vec::new();
        };
        let body_bytes = Arc::new(completed.body.clone());
        let response_headers: Vec<(String, String)> = completed
            .headers
            .iter()
            .filter(|(name, _)| !name.to_ascii_lowercase().starts_with("x-axp-"))
            .cloned()
            .collect();
        let frame_id_opt = target_frame_id(&completed.headers, self.last_active_frame_id);
        let fallback_origin = frame_id_opt
            .and_then(|fid| self.frames.get(&fid))
            .map(|f| normalized_origin(&f.url))
            .unwrap_or_default();
        let (cache_mode, req_headers, req_origin) = meta
            .request_id
            .and_then(|id| self.pending_fetch_meta.remove(&id))
            .unwrap_or((
                crate::js::FetchCacheMode::Default,
                Vec::new(),
                fallback_origin,
            ));
        let raw_resp = JsFetchResponse {
            status: completed.status,
            url: meta.url.clone(),
            headers: response_headers,
            body_bytes,
            timed_out: meta.timed_out,
        };
        let effective_resp = Arc::make_mut(&mut self.fetch_cache).apply_http_response(
            &req_origin,
            &meta.method,
            &meta.url,
            &meta.credentials,
            cache_mode,
            req_headers,
            &meta.cache_headers,
            raw_resp,
        );
        if let Some(req_id) = meta.request_id {
            Arc::make_mut(&mut self.fetch_cache).insert_by_id(req_id, effective_resp);
        } else if meta.method.eq_ignore_ascii_case("GET") && effective_resp.status != 0 {
            Arc::make_mut(&mut self.fetch_cache)
                .insert_prefetched(meta.url.clone(), effective_resp);
        }
        let Some(frame_id) = frame_id_opt else {
            return Vec::new();
        };
        let (initial_done, origin) = {
            let Some(frame) = self.frames.get_mut(&frame_id) else {
                return Vec::new();
            };
            let was_pending = frame.pending_fetch_urls.remove(&(
                meta.method,
                meta.url,
                meta.body_hash,
                meta.credentials,
            ));
            let done = was_pending && frame.pending_fetch_urls.is_empty();
            (done, normalized_origin(&frame.url))
        };
        if initial_done {
            if meta.request_id.is_some() {
                return self.settle_initial_fetch_turn(frame_id, &origin);
            }
            if let Some(frame) = self.frames.get_mut(&frame_id)
                && let Some(html) = frame.initial_html.take()
            {
                let local_storage = self.local_storage_by_origin.entry(origin).or_default();
                let before_local_storage = local_storage.clone();
                replay_document_scripts(frame, &html, &self.fetch_cache, local_storage);
                return diff_local_storage(&before_local_storage, local_storage);
            }
        }
        Vec::new()
    }

    fn settle_initial_fetch_turn(
        &mut self,
        frame_id: u64,
        origin: &str,
    ) -> Vec<(String, Option<String>)> {
        if let Some(frame) = self.frames.get_mut(&frame_id) {
            frame.initial_html = None;
        }
        let before_ls = self
            .local_storage_by_origin
            .get(origin)
            .cloned()
            .unwrap_or_default();
        if let Ok(axp_browser_ipc::RendererToHost::TickFrameResult {
            pending_subresources,
            navigate_url,
            navigate_replace,
            ..
        }) = self.tick_frame_with_raf(frame_id, 0, false)
            && let Some(frame) = self.frames.get_mut(&frame_id)
        {
            frame.pending_tick_subresources.extend(pending_subresources);
            if let Some(url) = navigate_url {
                frame.pending_navigation = Some((url, navigate_replace));
            }
        }
        let after_ls = self
            .local_storage_by_origin
            .get(origin)
            .cloned()
            .unwrap_or_default();
        diff_local_storage(&before_ls, &after_ls)
    }

    fn ingest_image_subresource(&mut self, completed: &CompletedSubresource) {
        let key = super::bench_subresources::subresource_url_header(&completed.headers)
            .unwrap_or_else(|| format!("stream:{}", completed.stream_id));
        let _ = self.image_cache.insert_or_decode(key, &completed.body);
    }

    fn ingest_stylesheet_subresource(&mut self, completed: &CompletedSubresource) {
        let Ok(raw) = std::str::from_utf8(&completed.body) else {
            return;
        };
        let css = raw.strip_prefix('\u{FEFF}').unwrap_or(raw);
        if css.trim().is_empty() {
            return;
        }
        let Some(frame_id) = target_frame_id(&completed.headers, self.last_active_frame_id) else {
            return;
        };
        let Some(frame) = self.frames.get_mut(&frame_id) else {
            return;
        };
        append_external_stylesheet(&mut frame.dom, css);
        let interaction = frame.interaction_state();
        frame.styles = compute_styles_with_state(
            &frame.dom,
            &MediaEnv::default(),
            &frame.cosmetic_selectors,
            &interaction,
        );
        frame.layout = compute_layout(&frame.dom, &frame.styles, frame.viewport);
        frame.styles_dirty = false;
        frame.layout_dirty = false;
        frame.mutation_seq = frame.mutation_seq.saturating_add(1);
        frame.cursor = frame.cursor.saturating_add(1);
    }

    fn ingest_script_subresource(
        &mut self,
        completed: &CompletedSubresource,
    ) -> Vec<(String, Option<String>)> {
        let Ok(raw) = std::str::from_utf8(&completed.body) else {
            return Vec::new();
        };
        let source = raw.strip_prefix('\u{FEFF}').unwrap_or(raw);
        if source.trim().is_empty() {
            return Vec::new();
        }
        let limits = self.active_js_limits();
        let max_hints = self.max_subresource_hints();
        let Some(frame_id) = target_frame_id(&completed.headers, self.last_active_frame_id) else {
            return Vec::new();
        };
        let Some(frame) = self.frames.get_mut(&frame_id) else {
            return Vec::new();
        };
        let url_opt = super::bench_subresources::subresource_url_header(&completed.headers);
        let allow_origin = completed.headers.iter().find_map(|(name, value)| {
            name.eq_ignore_ascii_case("access-control-allow-origin")
                .then(|| value.trim().to_owned())
        });
        let (is_module_url, is_tracked) = if let Some(ref raw_url) = url_opt {
            let resolved = resolve_url_against_base(&frame.url, raw_url);
            let is_mod = is_module_script_url(&frame.dom, &frame.url, raw_url)
                || is_module_script_url(&frame.dom, &frame.url, &resolved)
                || frame.module_script_urls.contains(&resolved)
                || (frame.pending_script_urls.contains(&resolved)
                    && !is_tracked_script_url(frame, raw_url));
            let module_sources = Arc::make_mut(&mut frame.module_sources);
            module_sources.insert(
                resolved.clone(),
                ModuleFetchResponse {
                    source: source.to_owned(),
                    allow_origin: allow_origin.clone(),
                },
            );
            module_sources.insert(
                raw_url.clone(),
                ModuleFetchResponse {
                    source: source.to_owned(),
                    allow_origin,
                },
            );
            frame
                .script_sources
                .insert(resolved.clone(), source.to_owned());
            frame
                .script_sources
                .insert(raw_url.clone(), source.to_owned());
            let tracked = is_tracked_script_url(frame, raw_url)
                || frame.pending_script_urls.contains(&resolved);
            frame.pending_script_urls.remove(&resolved);
            frame.pending_script_urls.remove(raw_url);
            let iframe_tracked =
                mark_iframe_script_completed(frame, &resolved, raw_url, source, max_hints);
            if is_mod {
                queue_module_static_imports(frame, &resolved, source, max_hints);
            }
            (is_mod, tracked || iframe_tracked)
        } else {
            (false, false)
        };
        if is_tracked || is_module_url {
            let mut writes = self.try_finalize_pending_scripts(frame_id);
            writes.extend(self.try_finalize_pending_iframes(frame_id));
            return writes;
        }
        let origin = normalized_origin(&frame.url);
        let local_storage = self.local_storage_by_origin.entry(origin).or_default();
        let before_local_storage = local_storage.clone();
        if let Err(err) = apply_script_to_frame(frame, source, &self.fetch_cache, local_storage) {
            frame.last_script_error = Some(err.to_string());
        }
        if let Some(ref raw_url) = url_opt {
            self.dispatch_dynamic_script_load(frame_id, raw_url, limits);
        }
        let Some(frame) = self.frames.get(&frame_id) else {
            return Vec::new();
        };
        let origin = normalized_origin(&frame.url);
        let local_storage = self.local_storage_by_origin.entry(origin).or_default();
        diff_local_storage(&before_local_storage, local_storage)
    }

    fn dispatch_dynamic_script_load(
        &mut self,
        frame_id: u64,
        raw_url: &str,
        limits: crate::js::JsLimits,
    ) {
        let Some(frame) = self.frames.get_mut(&frame_id) else {
            return;
        };
        let script_slots =
            super::bench_subresources::find_matching_dynamic_script_slots(frame, raw_url);
        if script_slots.is_empty() || frame.js_actor.is_none() {
            return;
        }
        let origin = normalized_origin(&frame.url);
        let local_storage = self
            .local_storage_by_origin
            .entry(origin.clone())
            .or_default();
        let fetch_cache = Arc::clone(&self.fetch_cache);
        let frame_url = frame.url.clone();
        let raf_mode = frame.js_raf_mode;
        let farbling_seed = frame.js_farbling_seed;
        for (slot_idx, slot_gen) in script_slots {
            let turn_state = super::bench_subresources::take_turn_state(frame, local_storage);
            let (returned, dispatch_res) = match frame.js_actor.as_mut() {
                Some(actor) => actor.dispatch_dom_event(
                    turn_state,
                    slot_idx,
                    slot_gen,
                    "load".to_owned(),
                    false,
                    false,
                    None,
                    limits,
                    Some(frame_url.clone()),
                    Arc::clone(&fetch_cache),
                    raf_mode,
                    farbling_seed,
                ),
                None => (turn_state, Ok(crate::js::JsRunOutcome::default())),
            };
            super::bench_subresources::restore_turn_state(frame, local_storage, returned);
            match dispatch_res {
                Ok(outcome) => {
                    apply_turn_side_effects(frame, &outcome);
                    append_pending_fetch_hints(
                        &mut frame.pending_tick_subresources,
                        &outcome.pending_fetches,
                    );
                    for pf in &outcome.pending_fetches {
                        let req_origin =
                            pf.request_origin.clone().unwrap_or_else(|| origin.clone());
                        self.pending_fetch_meta.insert(
                            pf.request_id,
                            (pf.cache_mode, pf.headers.clone(), req_origin),
                        );
                    }
                }
                Err(error) => frame.last_script_error = Some(error.to_string()),
            }
        }
    }

    fn ingest_document_subresource(
        &mut self,
        completed: &CompletedSubresource,
    ) -> Vec<(String, Option<String>)> {
        let Ok(raw) = std::str::from_utf8(&completed.body) else {
            return Vec::new();
        };
        let html = raw.strip_prefix('\u{FEFF}').unwrap_or(raw);
        let max_hints = self.max_subresource_hints();
        let Some(frame_id) = target_frame_id(&completed.headers, self.last_active_frame_id) else {
            return Vec::new();
        };
        let Some(frame) = self.frames.get_mut(&frame_id) else {
            return Vec::new();
        };
        let Some(raw_url) = super::bench_subresources::subresource_url_header(&completed.headers)
        else {
            return Vec::new();
        };
        let resolved_url = resolve_url_against_base(&frame.url, &raw_url);
        let resolved_no_frag = strip_url_fragment(&resolved_url);
        let raw_no_frag = strip_url_fragment(&raw_url);
        let matching_slots: Vec<(u32, u32, String)> = frame
            .dom
            .iter_slots()
            .filter_map(|slot| {
                if !slot.tag().is_some_and(|t| t.eq_ignore_ascii_case("iframe"))
                    || !frame.dom.is_connected(slot.slot_index)
                {
                    return None;
                }
                let src = slot.attr("src")?.trim();
                let is_blob = src
                    .get(..5)
                    .is_some_and(|p| p.eq_ignore_ascii_case("blob:"));
                if src.is_empty() || src.eq_ignore_ascii_case("about:blank") || is_blob {
                    return None;
                }
                let slot_resolved = resolve_url_against_base(&frame.url, src);
                (strip_url_fragment(&slot_resolved) == resolved_no_frag
                    || strip_url_fragment(src) == raw_no_frag)
                    .then_some((slot.slot_index, slot.generation, slot_resolved))
            })
            .collect();

        for (iframe_slot, generation, slot_resolved) in matching_slots {
            let loaded = frame.child_frames.get(&iframe_slot).is_some_and(|c| {
                c.generation == generation
                    && c.loaded
                    && strip_url_fragment(&c.url) == resolved_no_frag
            });
            let pending = frame.pending_iframes.get(&iframe_slot).is_some_and(|p| {
                p.generation == generation
                    && strip_url_fragment(&p.resolved_url) == resolved_no_frag
            });
            if loaded || pending {
                continue;
            }
            let effective_url = if !resolved_url.contains('#')
                && let Some(frag_idx) = slot_resolved.find('#')
            {
                format!("{resolved_url}{}", &slot_resolved[frag_idx..])
            } else {
                resolved_url.clone()
            };
            let child_dom = parse_html_chunked(html);
            let manifest = collect_ordered_scripts(&child_dom, &effective_url);
            let iframe_import_map = Arc::new(manifest.import_map);
            frame.child_frames.insert(
                iframe_slot,
                ChildFrameDoc {
                    dom: child_dom,
                    url: effective_url.clone(),
                    generation,
                    loaded: false,
                    write_buf: String::new(),
                },
            );
            let missing_scripts = collect_iframe_missing_scripts(
                frame,
                &iframe_import_map,
                &manifest.entries,
                &effective_url,
                max_hints,
            );
            frame.pending_iframes.insert(
                iframe_slot,
                PendingIframeLoad {
                    generation,
                    resolved_url: effective_url,
                    pending_script_urls: missing_scripts,
                    pending_script_order: manifest.entries,
                    import_map: iframe_import_map,
                },
            );
        }
        self.try_finalize_pending_iframes(frame_id)
    }

    fn try_finalize_pending_iframes(&mut self, frame_id: u64) -> Vec<(String, Option<String>)> {
        let limits = self.active_js_limits();
        let Some(frame) = self.frames.get_mut(&frame_id) else {
            return Vec::new();
        };
        let mut ready_slots: Vec<u32> = frame
            .pending_iframes
            .iter()
            .filter_map(|(&slot, p)| p.pending_script_urls.is_empty().then_some(slot))
            .collect();
        if ready_slots.is_empty() {
            return Vec::new();
        }
        ready_slots.sort_unstable();
        let origin = normalized_origin(&frame.url);
        let local_storage = self.local_storage_by_origin.entry(origin).or_default();
        let before_storage = local_storage.clone();
        let fetch_cache = Arc::clone(&self.fetch_cache);

        for iframe_slot in ready_slots {
            let Some(pending) = frame.pending_iframes.remove(&iframe_slot) else {
                continue;
            };
            let still_live = frame
                .dom
                .get_checked(iframe_slot, pending.generation)
                .is_some()
                && frame.dom.is_connected(iframe_slot);
            if !still_live {
                frame.child_frames.remove(&iframe_slot);
                continue;
            }
            let iframe_url = pending.resolved_url.clone();
            let (mut classic_scripts, module_entries) =
                collect_iframe_scripts(frame, &iframe_url, pending.pending_script_order);
            if let Some(child) = frame.child_frames.get_mut(&iframe_slot) {
                child.loaded = true;
                child.url = pending.resolved_url;
            }
            let epoch = frame.document_epoch;
            let raf_mode = frame.js_raf_mode;
            let farbling_seed = frame.js_farbling_seed;
            let module_sources = Arc::clone(&frame.module_sources);
            let turn_state = TurnState {
                dom: std::mem::take(&mut frame.dom),
                local_storage: std::mem::take(local_storage),
                session_storage: std::mem::take(&mut frame.session_storage),
                child_frames: std::mem::take(&mut frame.child_frames),
            };
            let actor = frame
                .js_actor
                .get_or_insert_with(|| JsRealmActor::new(epoch));
            if classic_scripts.len() > 1 {
                let combined = classic_scripts.join("\n;\n");
                classic_scripts = vec![combined];
            }
            let (returned, outcome, err) = actor.run_child_iframe(
                turn_state,
                iframe_slot,
                pending.generation,
                classic_scripts,
                module_entries,
                limits,
                Some(frame.url.clone()),
                Arc::clone(&fetch_cache),
                module_sources,
                pending.import_map,
                raf_mode,
                farbling_seed,
            );
            frame.dom = returned.dom;
            *local_storage = returned.local_storage;
            frame.session_storage = returned.session_storage;
            frame.child_frames = returned.child_frames;
            if let Some(error) = err {
                frame.last_script_error = Some(error.to_string());
            }
            apply_turn_side_effects(frame, &outcome);
            append_pending_fetch_hints(
                &mut frame.pending_tick_subresources,
                &outcome.pending_fetches,
            );
            let default_origin = normalized_origin(&frame.url);
            for pf in &outcome.pending_fetches {
                let req_origin = pf
                    .request_origin
                    .clone()
                    .unwrap_or_else(|| default_origin.clone());
                self.pending_fetch_meta.insert(
                    pf.request_id,
                    (pf.cache_mode, pf.headers.clone(), req_origin),
                );
            }
        }
        diff_local_storage(&before_storage, local_storage)
    }
}

fn collect_iframe_missing_scripts(
    frame: &mut super::frame_state::FrameState,
    import_map: &crate::js::ImportMap,
    entries: &[PendingScriptEntry],
    iframe_url: &str,
    max_hints: usize,
) -> std::collections::HashSet<String> {
    let mut missing = std::collections::HashSet::new();
    let mut new_hints = Vec::new();
    let budget = max_hints.saturating_sub(frame.pending_tick_subresources.len());
    for entry in entries {
        match entry {
            PendingScriptEntry::ExternalModule { resolved_url, .. } => {
                if let Some(src) = frame
                    .module_sources
                    .get(resolved_url)
                    .map(|m| m.source.clone())
                {
                    let rem = budget.saturating_sub(new_hints.len());
                    queue_iframe_module_imports(
                        import_map,
                        &frame.module_sources,
                        &mut frame.seen_subresource_urls,
                        &mut missing,
                        &mut new_hints,
                        resolved_url,
                        &src,
                        rem,
                    );
                } else {
                    push_missing_script(
                        resolved_url,
                        &mut missing,
                        &mut frame.seen_subresource_urls,
                        &mut new_hints,
                        budget,
                    );
                }
            }
            PendingScriptEntry::ExternalClassic { resolved_url, .. }
            | PendingScriptEntry::ExternalDefer { resolved_url, .. } => {
                if !frame.script_sources.contains_key(resolved_url) {
                    push_missing_script(
                        resolved_url,
                        &mut missing,
                        &mut frame.seen_subresource_urls,
                        &mut new_hints,
                        budget,
                    );
                }
            }
            PendingScriptEntry::InlineModule(src) => {
                let rem = budget.saturating_sub(new_hints.len());
                queue_iframe_module_imports(
                    import_map,
                    &frame.module_sources,
                    &mut frame.seen_subresource_urls,
                    &mut missing,
                    &mut new_hints,
                    iframe_url,
                    src,
                    rem,
                );
            }
            PendingScriptEntry::InlineClassic(_) | PendingScriptEntry::ImportMap(_) => {}
        }
    }
    frame.pending_tick_subresources.extend(new_hints);
    missing
}

fn push_missing_script(
    url: &str,
    missing: &mut std::collections::HashSet<String>,
    seen: &mut std::collections::HashSet<String>,
    new_hints: &mut Vec<WireSubresourceHint>,
    budget: usize,
) {
    if new_hints.len() < budget && !missing.contains(url) && seen.insert(url.to_owned()) {
        missing.insert(url.to_owned());
        new_hints.push(WireSubresourceHint::get(
            WireSubresourceKind::Script,
            url.to_owned(),
        ));
    }
}

fn mark_iframe_script_completed(
    frame: &mut crate::engine::frame_state::FrameState,
    resolved: &str,
    raw_url: &str,
    source: &str,
    max_hints: usize,
) -> bool {
    let mut iframe_tracked = false;
    let mut queues: Vec<(u32, String)> = Vec::new();
    for (&slot, pending) in &mut frame.pending_iframes {
        if pending.pending_script_urls.remove(resolved)
            || pending.pending_script_urls.remove(raw_url)
        {
            iframe_tracked = true;
            if !is_classic_iframe_entry(&pending.pending_script_order, raw_url, resolved) {
                queues.push((slot, resolved.to_owned()));
            }
        }
    }
    for (slot, mod_url) in queues {
        let mut new_hints = Vec::new();
        if let Some(pending) = frame.pending_iframes.get_mut(&slot) {
            queue_iframe_module_imports(
                &pending.import_map,
                &frame.module_sources,
                &mut frame.seen_subresource_urls,
                &mut pending.pending_script_urls,
                &mut new_hints,
                &mod_url,
                source,
                max_hints.saturating_sub(frame.pending_tick_subresources.len()),
            );
        }
        frame.pending_tick_subresources.extend(new_hints);
    }
    iframe_tracked
}

fn is_classic_iframe_entry(
    entries: &[PendingScriptEntry],
    raw_url: &str,
    resolved_url: &str,
) -> bool {
    entries.iter().any(|entry| match entry {
        PendingScriptEntry::ExternalClassic {
            raw_url: r,
            resolved_url: res,
        }
        | PendingScriptEntry::ExternalDefer {
            raw_url: r,
            resolved_url: res,
        } => r == raw_url || res == resolved_url,
        _ => false,
    })
}

#[allow(clippy::too_many_arguments)]
fn queue_iframe_module_imports(
    import_map: &crate::js::ImportMap,
    module_sources: &std::collections::HashMap<String, ModuleFetchResponse>,
    seen_urls: &mut std::collections::HashSet<String>,
    pending_urls: &mut std::collections::HashSet<String>,
    new_hints: &mut Vec<WireSubresourceHint>,
    root_url: &str,
    root_source: &str,
    hint_budget: usize,
) {
    let mut visited = std::collections::HashSet::new();
    let mut stack = vec![(root_url.to_owned(), root_source.to_owned())];
    while let Some((mod_url, src)) = stack.pop() {
        if !visited.insert(mod_url.clone()) {
            continue;
        }
        for spec in parse_static_module_imports(&src) {
            let Some(resolved) = import_map.resolve(&spec, Some(&mod_url)) else {
                continue;
            };
            if let Some(cached) = module_sources.get(&resolved) {
                if !visited.contains(&resolved) {
                    stack.push((resolved, cached.source.clone()));
                }
                continue;
            }
            pending_urls.insert(resolved.clone());
            if new_hints.len() < hint_budget && seen_urls.insert(resolved.clone()) {
                new_hints.push(WireSubresourceHint::get(
                    WireSubresourceKind::Script,
                    resolved,
                ));
            }
        }
    }
}

fn collect_iframe_scripts(
    frame: &super::frame_state::FrameState,
    iframe_url: &str,
    entries: Vec<PendingScriptEntry>,
) -> (Vec<String>, Vec<(String, String)>) {
    let mut classic = Vec::new();
    let mut modules = Vec::new();
    for entry in entries {
        match entry {
            PendingScriptEntry::InlineClassic(src) => {
                classic.push(src);
            }
            PendingScriptEntry::InlineModule(src) => {
                modules.push((iframe_url.to_owned(), src));
            }
            PendingScriptEntry::ExternalClassic {
                raw_url,
                resolved_url,
            }
            | PendingScriptEntry::ExternalDefer {
                raw_url,
                resolved_url,
            } => {
                if let Some(src) = frame
                    .script_sources
                    .get(&resolved_url)
                    .or_else(|| frame.script_sources.get(&raw_url))
                {
                    classic.push(src.clone());
                }
            }
            PendingScriptEntry::ExternalModule {
                raw_url,
                resolved_url,
            } => {
                if let Some(src) = frame
                    .module_sources
                    .get(&resolved_url)
                    .or_else(|| frame.module_sources.get(&raw_url))
                    .map(|m| m.source.clone())
                {
                    modules.push((resolved_url, src));
                }
            }
            PendingScriptEntry::ImportMap(_) => {}
        }
    }
    (classic, modules)
}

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

pub(super) use crate::js::http_cache::strip_url_fragment;

#[cfg(test)]
mod tests {
    use axp_browser_ipc::{RendererToHost, WireSubresourceKind};

    use crate::engine::CoreRenderer;
    use crate::subresource::CompletedSubresource;

    fn make_completed(
        stream_id: u64,
        frame_id: u64,
        kind: &str,
        url: &str,
        content_type: &str,
        body: &str,
    ) -> CompletedSubresource {
        CompletedSubresource {
            stream_id,
            status: 200,
            headers: vec![
                ("x-axp-frame-id".to_owned(), frame_id.to_string()),
                ("x-axp-kind".to_owned(), kind.to_owned()),
                ("x-axp-url".to_owned(), url.to_owned()),
                ("content-type".to_owned(), content_type.to_owned()),
            ],
            body: body.as_bytes().to_vec(),
        }
    }

    #[test]
    fn static_iframe_fetches_child_html_and_relative_script_and_fires_onload() {
        let mut renderer = CoreRenderer::new();
        let html = r#"<!doctype html><html><body>
            <div id="status">init</div>
            <iframe id="sub" src="/sub/child.html"></iframe>
            <script>
              window.onChildReady = function(msg) {
                var el = document.getElementById("sub").contentDocument.getElementById("child-out");
                document.getElementById("status").textContent = msg + ":" + el.textContent;
              };
              window.loaded = false;
              document.getElementById("sub").onload = function() {
                window.loaded = true;
                var cur = document.getElementById("status").textContent;
                document.getElementById("status").textContent = cur + ":loaded";
              };
            </script>
        </body></html>"#;

        let nav = renderer
            .open_url(
                1,
                "http://127.0.0.1:8080/index.html",
                Some(html),
                Vec::new(),
            )
            .expect("open parent");
        let (frame_id, subresources) = match nav {
            RendererToHost::Navigated {
                frame_id,
                subresources,
                ..
            } => (frame_id, subresources),
            other => panic!("expected Navigated, got {other:?}"),
        };
        assert!(subresources.iter().any(|h| {
            h.kind == WireSubresourceKind::Document && h.raw_url == "/sub/child.html"
        }));

        let child_html = r#"<!doctype html><html><body>
            <div id="child-out">before</div>
            <script src="child.js"></script>
        </body></html>"#;
        let _ = renderer.ingest_completed_subresource(make_completed(
            1,
            frame_id,
            "document",
            "/sub/child.html",
            "text/html",
            child_html,
        ));

        let tick = renderer.tick_frame(frame_id, 0).expect("tick after html");
        let pending = match tick {
            RendererToHost::TickFrameResult {
                pending_subresources,
                ..
            } => pending_subresources,
            other => panic!("expected TickFrameResult, got {other:?}"),
        };
        assert!(
            pending.iter().any(|h| {
                h.kind == WireSubresourceKind::Script
                    && h.raw_url == "http://127.0.0.1:8080/sub/child.js"
            }),
            "expected resolved child script URL, got {pending:?}"
        );

        let child_js = r#"
            document.getElementById("child-out").textContent = "after";
            window.parent.onChildReady("ok");
        "#;
        let _ = renderer.ingest_completed_subresource(make_completed(
            2,
            frame_id,
            "script",
            "http://127.0.0.1:8080/sub/child.js",
            "application/javascript",
            child_js,
        ));

        let q = renderer
            .query_selector_text(frame_id, "#status")
            .expect("query status");
        match q {
            RendererToHost::QuerySelectorTextResult { found, text } => {
                assert!(found);
                assert_eq!(text.as_deref(), Some("ok:after:loaded"));
            }
            other => panic!("unexpected query result: {other:?}"),
        }
    }

    #[test]
    fn dynamic_iframe_discovers_document_and_ticks_child_raf() {
        let mut renderer = CoreRenderer::new();
        let html = r#"<!doctype html><html><body>
            <div id="container"></div>
            <div id="status">waiting</div>
            <script>
              window.onChildTick = function(val) {
                document.getElementById("status").textContent = "raf:" + val;
              };
              var f = document.createElement("iframe");
              f.id = "dyn";
              f.src = "/sub/child.html";
              document.getElementById("container").appendChild(f);
            </script>
        </body></html>"#;

        let nav = renderer
            .open_url(
                1,
                "http://127.0.0.1:8080/index.html",
                Some(html),
                Vec::new(),
            )
            .expect("open parent");
        let (frame_id, subresources) = match nav {
            RendererToHost::Navigated {
                frame_id,
                subresources,
                ..
            } => (frame_id, subresources),
            other => panic!("expected Navigated, got {other:?}"),
        };
        assert!(subresources.iter().any(|h| {
            h.kind == WireSubresourceKind::Document && h.raw_url == "/sub/child.html"
        }));

        let child_html = r#"<!doctype html><html><body>
            <div id="c">0</div>
            <script>
              requestAnimationFrame(function() {
                document.getElementById("c").textContent = "1";
                window.parent.onChildTick(document.getElementById("c").textContent);
              });
            </script>
        </body></html>"#;
        let _ = renderer.ingest_completed_subresource(make_completed(
            1,
            frame_id,
            "document",
            "/sub/child.html",
            "text/html",
            child_html,
        ));

        let _ = renderer.tick_frame(frame_id, 16).expect("tick child raf");
        let q = renderer
            .query_selector_text(frame_id, "#status")
            .expect("query status");
        match q {
            RendererToHost::QuerySelectorTextResult { found, text } => {
                assert!(found);
                assert_eq!(text.as_deref(), Some("raf:1"));
            }
            other => panic!("unexpected query result: {other:?}"),
        }
    }

    #[test]
    fn importmap_inline_module_discovers_mapped_and_transitive_deps_and_executes() {
        let mut renderer = CoreRenderer::new();
        let html = r#"<!doctype html><html><head>
            <script type="importmap">
            {
                "imports": {
                    "pkg": "/libs/pkg/index.js",
                    "pkg/": "/libs/pkg/"
                }
            }
            </script>
        </head><body>
            <div id="out">pending</div>
            <script type="module">
                import { x } from 'pkg';
                import { y } from 'pkg/sub/a.js';
                document.getElementById('out').textContent = x + ':' + y;
            </script>
        </body></html>"#;

        let nav = renderer
            .open_url(
                1,
                "http://127.0.0.1:8080/app/index.html",
                Some(html),
                Vec::new(),
            )
            .expect("open importmap page");
        let (frame_id, subresources) = match nav {
            RendererToHost::Navigated {
                frame_id,
                subresources,
                ..
            } => (frame_id, subresources),
            other => panic!("expected Navigated, got {other:?}"),
        };
        assert!(
            subresources.iter().any(|h| {
                h.kind == WireSubresourceKind::Script
                    && h.raw_url == "http://127.0.0.1:8080/libs/pkg/index.js"
            }),
            "expected mapped 'pkg' script hint, got {subresources:?}"
        );
        assert!(
            subresources.iter().any(|h| {
                h.kind == WireSubresourceKind::Script
                    && h.raw_url == "http://127.0.0.1:8080/libs/pkg/sub/a.js"
            }),
            "expected mapped 'pkg/sub/a.js' script hint, got {subresources:?}"
        );
        assert_eq!(renderer.last_script_error(frame_id), None);

        // Ingest pkg/index.js (leaf module).
        let _ = renderer.ingest_completed_subresource(make_completed(
            1,
            frame_id,
            "script",
            "http://127.0.0.1:8080/libs/pkg/index.js",
            "application/javascript",
            "export const x = 'hello';",
        ));

        // Ingest pkg/sub/a.js which transitively imports ./b.js.
        let _ = renderer.ingest_completed_subresource(make_completed(
            2,
            frame_id,
            "script",
            "http://127.0.0.1:8080/libs/pkg/sub/a.js",
            "application/javascript",
            "import { b } from './b.js'; export const y = 'a-' + b;",
        ));

        let RendererToHost::TickFrameResult {
            pending_subresources: pending,
            ..
        } = renderer
            .tick_frame(frame_id, 0)
            .expect("tick for transitive")
        else {
            panic!("expected TickFrameResult");
        };
        assert!(pending.iter().any(|h| {
            h.kind == WireSubresourceKind::Script
                && h.raw_url == "http://127.0.0.1:8080/libs/pkg/sub/b.js"
        }));
        let _ = renderer.ingest_completed_subresource(make_completed(
            3,
            frame_id,
            "script",
            "http://127.0.0.1:8080/libs/pkg/sub/b.js",
            "application/javascript",
            "export const b = 'world';",
        ));
        assert_eq!(renderer.last_script_error(frame_id), None);
        let q = renderer
            .query_selector_text(frame_id, "#out")
            .expect("query out");
        match q {
            RendererToHost::QuerySelectorTextResult { found, text } => {
                assert!(found);
                assert_eq!(text.as_deref(), Some("hello:a-world"));
            }
            other => panic!("unexpected query result: {other:?}"),
        }
    }
}
