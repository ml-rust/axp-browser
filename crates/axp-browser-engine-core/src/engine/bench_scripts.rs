//! Spec-ordered script execution phases (classic, defer, module, and lifecycle)
//! for [`CoreRenderer`] benchmark and pending-script finalization.

use std::collections::HashMap;
use std::sync::Arc;

use axp_browser_ipc::{WireSubresourceHint, WireSubresourceKind};

use crate::js::{JsLimits, JsRealmActor};

use super::bench_subresources::{
    record_turn_subresource_hints, restore_turn_state, take_turn_state,
};
use super::frame_state::{FetchCacheMap, FrameState, apply_turn_side_effects};
use super::script_manifest::{
    ClassicScriptRun, PendingScriptEntry, build_paused_script_entries,
    collect_written_external_scripts, find_external_script_slot, find_inline_classic_script_slot,
};

pub(super) fn run_ordered_script_phases(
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
                            classic_items.push((code.to_string(), slot));
                        } else {
                            defer_items.push((code.to_string(), slot));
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
                    module_phase.push((resolved_url.clone(), source.to_string()));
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

pub(super) fn finish_turn_outcome(
    frame: &mut FrameState,
    outcome: &crate::js::JsRunOutcome,
    max_hints: usize,
) {
    apply_turn_side_effects(frame, outcome);
    record_turn_subresource_hints(frame, outcome, max_hints);
}
