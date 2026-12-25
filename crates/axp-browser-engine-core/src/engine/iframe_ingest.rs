//! Script and module graph tracking helpers for pending `<iframe>` loads.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use axp_browser_ipc::{WireSubresourceHint, WireSubresourceKind};

use crate::js::{ImportMap, ModuleFetchResponse, parse_static_module_imports};

use super::bench::PendingScriptEntry;
use super::frame_state::FrameState;
use super::subresource_ingest::{resolve_url_against_base, strip_url_fragment};

/// Register matching `<iframe src>` slots in `frame` as pending loads.
pub(super) fn register_matching_iframe_slots(
    frame: &mut FrameState,
    matching_slots: Vec<(u32, u32, String, Option<String>)>,
    html: &str,
    resolved_no_frag: &str,
    effective_no_frag: &str,
    effective_base_url: &str,
    max_hints: usize,
) {
    for (iframe_slot, generation, slot_resolved, sandbox_attr) in matching_slots {
        let loaded =
            frame.child_frames.get(&iframe_slot).is_some_and(|c| {
                c.generation == generation
                    && c.loaded
                    && (strip_url_fragment(&c.url) == resolved_no_frag
                        || strip_url_fragment(&c.url) == effective_no_frag)
            }) || frame
                .agent_pool
                .is_slot_loaded(iframe_slot, generation, resolved_no_frag)
                || frame
                    .agent_pool
                    .is_slot_loaded(iframe_slot, generation, effective_no_frag);
        let pending = frame.pending_iframes.get(&iframe_slot).is_some_and(|p| {
            p.generation == generation
                && (strip_url_fragment(&p.resolved_url) == resolved_no_frag
                    || strip_url_fragment(&p.resolved_url) == effective_no_frag)
        });
        if loaded || pending {
            continue;
        }
        let effective_url = if !effective_base_url.contains('#')
            && let Some(frag_idx) = slot_resolved.find('#')
        {
            format!("{effective_base_url}{}", &slot_resolved[frag_idx..])
        } else {
            effective_base_url.to_owned()
        };
        let (opaque_origin, allow_scripts) =
            crate::js::parse_iframe_sandbox_flags(sandbox_attr.as_deref());
        let child_dom = crate::dom::parse_html_chunked(html);
        let (missing_scripts, pending_script_order, iframe_import_map) = if allow_scripts {
            let manifest = super::bench::collect_ordered_scripts(&child_dom, &effective_url);
            let im = Arc::new(manifest.import_map);
            let missing = collect_iframe_missing_scripts(
                frame,
                &im,
                &manifest.entries,
                &effective_url,
                max_hints,
            );
            (missing, manifest.entries, im)
        } else {
            (HashSet::new(), Vec::new(), Arc::new(ImportMap::default()))
        };
        frame.child_frames.insert(
            iframe_slot,
            crate::js::ChildFrameDoc {
                dom: child_dom,
                url: effective_url.clone(),
                generation,
                loaded: false,
                write_buf: String::new(),
                opaque_origin,
                allow_scripts,
                inherited_origin_url: None,
            },
        );
        frame.pending_iframes.insert(
            iframe_slot,
            super::frame_state::PendingIframeLoad {
                generation,
                resolved_url: effective_url,
                pending_script_urls: missing_scripts,
                pending_script_order,
                import_map: iframe_import_map,
            },
        );
    }
}

/// Replace matching iframe slots with a static, sandboxed crashed-site error document.
pub(super) fn replace_crashed_iframe_slots(
    frame: &mut FrameState,
    matching_slots: &[(u32, u32, String, Option<String>)],
    effective_base_url: &str,
    html: &str,
) {
    let dom = crate::dom::parse_html_chunked(html);
    for &(iframe_slot, generation, _, _) in matching_slots {
        for (_, agent) in frame.agent_pool.iter_mut() {
            agent.docs.retain(|_, doc| doc.iframe_slot != iframe_slot);
        }
        frame.child_frames.insert(
            iframe_slot,
            crate::js::ChildFrameDoc {
                dom: dom.clone(),
                url: effective_base_url.to_owned(),
                generation,
                loaded: true,
                write_buf: String::new(),
                opaque_origin: true,
                allow_scripts: false,
                inherited_origin_url: None,
            },
        );
        frame.pending_iframes.remove(&iframe_slot);
    }
}

/// Collect connected `<iframe src>` slots in `frame` matching `resolved_no_frag` or `raw_no_frag`.
pub(super) fn collect_matching_iframe_slots(
    frame: &FrameState,
    resolved_no_frag: &str,
    raw_no_frag: &str,
) -> Vec<(u32, u32, String, Option<String>)> {
    frame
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
                .then_some((
                    slot.slot_index,
                    slot.generation,
                    slot_resolved,
                    slot.attr("sandbox").map(str::to_owned),
                ))
        })
        .collect()
}

/// Collect missing external classic and ES module script URLs required by a pending iframe.
pub(super) fn collect_iframe_missing_scripts(
    frame: &mut FrameState,
    import_map: &ImportMap,
    entries: &[PendingScriptEntry],
    iframe_url: &str,
    max_hints: usize,
) -> HashSet<String> {
    let mut missing = HashSet::new();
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
    missing: &mut HashSet<String>,
    seen: &mut HashSet<String>,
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

/// Mark a completed script/module URL across all pending iframes and queue transitive imports.
pub(super) fn mark_iframe_script_completed(
    frame: &mut FrameState,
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
    import_map: &ImportMap,
    module_sources: &HashMap<String, ModuleFetchResponse>,
    seen_urls: &mut HashSet<String>,
    pending_urls: &mut HashSet<String>,
    new_hints: &mut Vec<WireSubresourceHint>,
    root_url: &str,
    root_source: &str,
    hint_budget: usize,
) {
    let mut visited = HashSet::new();
    let mut stack: Vec<(String, Arc<str>)> = vec![(root_url.to_owned(), Arc::from(root_source))];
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
                    stack.push((resolved, Arc::clone(&cached.source)));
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

/// Partition resolved iframe script entries into classic scripts and ES modules.
pub(super) fn collect_iframe_scripts(
    frame: &FrameState,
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
                    classic.push(src.as_ref().to_owned());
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
                    .map(|m| m.source.as_ref().to_owned())
                {
                    modules.push((resolved_url, src));
                }
            }
            PendingScriptEntry::ImportMap(_) => {}
        }
    }
    (classic, modules)
}

pub(super) fn eval_dynamic_module_script(
    frame: &mut FrameState,
    url_opt: Option<&str>,
    source: &str,
    limits: crate::js::JsLimits,
    fetch_cache: &Arc<crate::js::FetchCacheMap>,
    local_storage: &mut std::collections::HashMap<String, String>,
) -> Result<(), crate::error::CoreEngineError> {
    let entry_url = url_opt
        .map(|u| resolve_url_against_base(&frame.url, u))
        .unwrap_or_else(|| frame.url.clone());
    let epoch = frame.document_epoch;
    let frame_url = frame.url.clone();
    let raf_mode = frame.js_raf_mode;
    let farbling_seed = frame.js_farbling_seed;
    let module_sources = Arc::clone(&frame.module_sources);
    let import_map = Arc::clone(&frame.import_map);
    let turn_state = super::bench_subresources::take_turn_state(frame, local_storage);
    let actor = frame
        .js_actor
        .get_or_insert_with(|| crate::js::JsRealmActor::new(epoch));
    let (returned, outcome, err) = actor.eval_module_graph(
        turn_state,
        entry_url,
        source.to_owned(),
        limits,
        Some(frame_url),
        Arc::clone(fetch_cache),
        module_sources,
        import_map,
        raf_mode,
        farbling_seed,
    );
    super::bench_subresources::restore_turn_state(frame, local_storage, returned);
    super::frame_state::apply_turn_side_effects(frame, &outcome);
    super::frame_state::append_pending_fetch_hints(
        &mut frame.pending_tick_subresources,
        &outcome.pending_fetches,
    );
    err.map_or(Ok(()), Err)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn run_same_origin_iframe_turn(
    frame: &mut FrameState,
    local_storage: &mut std::collections::HashMap<String, String>,
    iframe_slot: u32,
    generation: u32,
    mut classic_scripts: Vec<String>,
    module_entries: Vec<(String, String)>,
    limits: crate::js::JsLimits,
    fetch_cache: &Arc<crate::js::FetchCacheMap>,
    import_map: Arc<crate::js::ImportMap>,
) -> crate::js::JsRunOutcome {
    let epoch = frame.document_epoch;
    let raf_mode = frame.js_raf_mode;
    let farbling_seed = frame.js_farbling_seed;
    let module_sources = Arc::clone(&frame.module_sources);
    let turn_state = crate::js::TurnState {
        dom: std::mem::take(&mut frame.dom),
        local_storage: std::mem::take(local_storage),
        session_storage: std::mem::take(&mut frame.session_storage),
        child_frames: std::mem::take(&mut frame.child_frames),
        frame_tree: std::mem::take(&mut frame.frame_tree),
    };
    let actor = frame
        .js_actor
        .get_or_insert_with(|| crate::js::JsRealmActor::new(epoch));
    if classic_scripts.len() > 1 {
        classic_scripts = vec![classic_scripts.join("\n;\n")];
    }
    let (returned, outcome, err) = actor.run_child_iframe(
        turn_state,
        iframe_slot,
        generation,
        classic_scripts,
        module_entries,
        limits,
        Some(frame.url.clone()),
        Arc::clone(fetch_cache),
        module_sources,
        import_map,
        raf_mode,
        farbling_seed,
    );
    frame.dom = returned.dom;
    *local_storage = returned.local_storage;
    frame.session_storage = returned.session_storage;
    frame.child_frames = returned.child_frames;
    frame.frame_tree = returned.frame_tree;
    if let Some(error) = err {
        frame.last_script_error = Some(error.to_string());
    }
    super::frame_state::apply_turn_side_effects(frame, &outcome);
    super::frame_state::append_pending_fetch_hints(
        &mut frame.pending_tick_subresources,
        &outcome.pending_fetches,
    );
    outcome
}

pub(super) fn register_ingested_script_source(
    frame: &mut FrameState,
    raw_url: &str,
    source: &str,
    allow_origin: Option<String>,
    max_hints: usize,
) -> (bool, bool, bool) {
    let resolved = resolve_url_against_base(&frame.url, raw_url);
    let is_dom_mod = super::frame_state::is_module_script_url(&frame.dom, &frame.url, raw_url)
        || super::frame_state::is_module_script_url(&frame.dom, &frame.url, &resolved);
    let is_mod = is_dom_mod
        || frame.module_script_urls.contains(&resolved)
        || (frame.pending_script_urls.contains(&resolved)
            && !super::bench::is_tracked_script_url(frame, raw_url));
    let shared: Arc<str> = Arc::from(source);
    let module_sources = Arc::make_mut(&mut frame.module_sources);
    module_sources.insert(
        resolved.clone(),
        crate::js::ModuleFetchResponse {
            source: Arc::clone(&shared),
            allow_origin: allow_origin.clone(),
        },
    );
    module_sources.insert(
        raw_url.to_owned(),
        crate::js::ModuleFetchResponse {
            source: Arc::clone(&shared),
            allow_origin,
        },
    );
    frame
        .script_sources
        .insert(resolved.clone(), Arc::clone(&shared));
    frame.script_sources.insert(raw_url.to_owned(), shared);
    let tracked = super::bench::is_tracked_script_url(frame, raw_url)
        || frame.pending_script_urls.contains(&resolved);
    frame.pending_script_urls.remove(&resolved);
    frame.pending_script_urls.remove(raw_url);
    let iframe_tracked = mark_iframe_script_completed(frame, &resolved, raw_url, source, max_hints);
    if is_mod {
        super::bench::queue_module_static_imports(frame, &resolved, source, max_hints);
    }
    (is_dom_mod, is_mod, tracked || iframe_tracked)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::CoreRenderer;

    #[test]
    fn ingested_script_shares_single_arc_str_across_frame_and_module_loader() {
        let mut renderer = CoreRenderer::new();
        let axp_browser_ipc::RendererToHost::Navigated { frame_id, .. } = renderer
            .open_url(
                1,
                "https://example.test/index.html",
                Some("<!doctype html><html><body></body></html>"),
                Vec::new(),
            )
            .expect("open page")
        else {
            panic!("expected Navigated");
        };
        let frame = renderer.frames.get_mut(&frame_id).expect("frame");
        let raw_url = "/assets/app.js";
        let resolved = "https://example.test/assets/app.js";
        let _ =
            register_ingested_script_source(frame, raw_url, "export const value = 7;", None, 16);
        let mod_resolved = frame.module_sources.get(resolved).expect("mod resolved");
        let mod_raw = frame.module_sources.get(raw_url).expect("mod raw");
        let scr_resolved = frame.script_sources.get(resolved).expect("script resolved");
        let scr_raw = frame.script_sources.get(raw_url).expect("script raw");
        assert!(Arc::ptr_eq(&mod_resolved.source, &mod_raw.source));
        assert!(Arc::ptr_eq(&mod_resolved.source, scr_resolved));
        assert!(Arc::ptr_eq(&mod_resolved.source, scr_raw));

        let loader =
            crate::js::ImportMapModuleLoader::new(Some("https://example.test/".to_owned()));
        loader.register_sources_from_map(&frame.module_sources);
        let loaded = loader
            .fetch_module_source(resolved)
            .expect("fetch from loader");
        assert!(Arc::ptr_eq(&mod_resolved.source, &loaded));
    }
}
