//! Subresource classification, script replay, DOM event dispatch, and turn side effects.

use std::collections::HashMap;
use std::sync::Arc;

use url::Url;

use super::bench_subresources::{apply_nav_outcome, restore_turn_state};
use super::frame_state::{FetchCacheMap, FrameState, take_frame_turn};
use crate::dom::{SlabDom, parse_html_chunked};
use crate::error::CoreEngineError;
use crate::js::{
    IsolatedWorldOutcome, JsLimits, JsRealmActor, JsRunOutcome, collect_script_items,
    execute_isolated_content_scripts, has_body_onload_attr,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SubresourceKind {
    Image,
    Stylesheet,
    Script,
    Fetch,
    Document,
    Font,
}

pub(super) fn classify_subresource(headers: &[(String, String)]) -> Option<SubresourceKind> {
    for (name, value) in headers {
        if !name.eq_ignore_ascii_case("x-axp-kind") {
            continue;
        }
        let kind = value.trim();
        if kind.eq_ignore_ascii_case("image") {
            return Some(SubresourceKind::Image);
        }
        if kind.eq_ignore_ascii_case("stylesheet") {
            return Some(SubresourceKind::Stylesheet);
        }
        if kind.eq_ignore_ascii_case("script") {
            return Some(SubresourceKind::Script);
        }
        if kind.eq_ignore_ascii_case("fetch") {
            return Some(SubresourceKind::Fetch);
        }
        if kind.eq_ignore_ascii_case("document") {
            return Some(SubresourceKind::Document);
        }
        if kind.eq_ignore_ascii_case("font") {
            return Some(SubresourceKind::Font);
        }
    }
    for (name, value) in headers {
        if !name.eq_ignore_ascii_case("content-type") {
            continue;
        }
        let media = value
            .split(';')
            .next()
            .unwrap_or(value)
            .trim()
            .to_ascii_lowercase();
        if media.starts_with("image/") {
            return Some(SubresourceKind::Image);
        }
        if media == "text/css" {
            return Some(SubresourceKind::Stylesheet);
        }
        if media.contains("javascript") || media.contains("ecmascript") {
            return Some(SubresourceKind::Script);
        }
        if media.starts_with("font/")
            || matches!(
                media.as_str(),
                "application/font-woff"
                    | "application/font-woff2"
                    | "application/x-font-ttf"
                    | "application/x-font-opentype"
                    | "application/vnd.ms-fontobject"
            )
        {
            return Some(SubresourceKind::Font);
        }
    }
    None
}

pub(super) use super::bench_subresources::parse_fetch_subresource_meta;

pub(super) fn is_module_script_url(dom: &SlabDom, base_url: &str, script_url: &str) -> bool {
    let base = Url::parse(base_url).ok();
    dom.iter_slots().any(|slot| {
        if !slot.tag().is_some_and(|t| t.eq_ignore_ascii_case("script")) {
            return false;
        }
        let is_module = slot
            .attr("type")
            .is_some_and(|t| t.trim().eq_ignore_ascii_case("module"));
        if !is_module {
            return false;
        }
        let Some(src) = slot.attr("src").map(str::trim).filter(|s| !s.is_empty()) else {
            return false;
        };
        if src == script_url {
            return true;
        }
        base.as_ref()
            .and_then(|b| b.join(src).ok())
            .is_some_and(|resolved| resolved.as_str() == script_url)
    })
}

pub(super) fn target_frame_id(headers: &[(String, String)], fallback: Option<u64>) -> Option<u64> {
    headers
        .iter()
        .find_map(|(name, value)| {
            name.eq_ignore_ascii_case("x-axp-frame-id")
                .then(|| value.trim().parse::<u64>().ok())
                .flatten()
        })
        .or(fallback)
}

pub(super) fn replay_document_scripts(
    frame: &mut FrameState,
    html: &str,
    fetch_cache: &Arc<FetchCacheMap>,
    local_storage: &mut HashMap<String, String>,
) {
    let dom = parse_html_chunked(html);
    if let Some(saved_local) = frame.replay_local_storage.take() {
        *local_storage = saved_local;
    }
    if let Some(saved_session) = frame.replay_session_storage.take() {
        frame.session_storage = saved_session;
    }
    if !collect_script_items(&dom).is_empty() || has_body_onload_attr(&dom) {
        let mut actor = JsRealmActor::new(frame.document_epoch);
        frame.dom = dom;
        let turn_state = take_frame_turn(frame, local_storage);
        let limits = JsLimits {
            allow_jit: frame.allow_jit,
            ..JsLimits::default()
        };
        let (returned, outcome, err) = actor.eval_document_scripts(
            turn_state,
            limits,
            Some(frame.url.clone()),
            Some(0),
            false,
            Arc::clone(fetch_cache),
            Arc::clone(&frame.module_sources),
            frame.js_raf_mode,
            frame.js_farbling_seed,
        );
        restore_turn_state(frame, local_storage, returned);
        frame.js_actor = Some(actor);
        if let Some((x, y)) = outcome.scroll_to {
            (frame.viewport.scroll_x, frame.viewport.scroll_y) = (x.max(0.0), y.max(0.0));
        }
        apply_nav_outcome(frame, &outcome);
        frame.last_script_error = err.map(|e| e.to_string());
        frame.canvas_frames = outcome.canvas_frames;
    } else {
        frame.js_actor = None;
        frame.last_script_error = None;
        frame.canvas_frames.clear();
        frame.dom = dom;
    }
    (frame.styles_dirty, frame.layout_dirty) = (true, true);
    frame.ensure_layout_fresh();
    frame.mutation_seq = frame.mutation_seq.saturating_add(1);
    frame.cursor = frame.cursor.saturating_add(1);
}

pub(super) fn apply_script_to_frame(
    frame: &mut FrameState,
    source: &str,
    fetch_cache: &Arc<FetchCacheMap>,
    local_storage: &mut HashMap<String, String>,
) -> Result<JsRunOutcome, CoreEngineError> {
    let limits = JsLimits {
        allow_jit: frame.allow_jit,
        ..JsLimits::default()
    };
    apply_script_to_frame_with_limits(frame, source, limits, fetch_cache, local_storage)
}

pub(super) fn apply_script_to_frame_with_limits(
    frame: &mut FrameState,
    source: &str,
    limits: JsLimits,
    fetch_cache: &Arc<FetchCacheMap>,
    local_storage: &mut HashMap<String, String>,
) -> Result<JsRunOutcome, CoreEngineError> {
    apply_script_to_frame_with_current(frame, source, None, limits, fetch_cache, local_storage)
}

pub(super) fn apply_script_to_frame_with_current(
    frame: &mut FrameState,
    source: &str,
    current_script: Option<(u32, u32)>,
    limits: JsLimits,
    fetch_cache: &Arc<FetchCacheMap>,
    local_storage: &mut HashMap<String, String>,
) -> Result<JsRunOutcome, CoreEngineError> {
    let epoch = frame.document_epoch;
    let url = frame.url.clone();
    let raf_mode = frame.js_raf_mode;
    let farbling_seed = frame.js_farbling_seed;
    let module_sources = Arc::clone(&frame.module_sources);
    let import_map = Arc::clone(&frame.import_map);
    let turn_state = take_frame_turn(frame, local_storage);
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
    let outcome = match result {
        Ok(outcome) => outcome,
        Err(error) => {
            frame.last_script_error = Some(error.to_string());
            return Err(error);
        }
    };
    apply_turn_side_effects(frame, &outcome);
    Ok(outcome)
}

pub(super) fn apply_isolated_scripts_to_frame(
    frame: &mut FrameState,
    scripts: &[String],
) -> Result<IsolatedWorldOutcome, CoreEngineError> {
    let limits = JsLimits {
        allow_jit: frame.allow_jit,
        ..JsLimits::default()
    };
    let outcome =
        execute_isolated_content_scripts(&mut frame.dom, scripts, limits, Some(&frame.url))?;
    if outcome.dom_mutated {
        frame.styles_dirty = true;
        frame.layout_dirty = true;
        frame.mutation_seq = frame.mutation_seq.saturating_add(1);
        frame.cursor = frame.cursor.saturating_add(1);
    }
    Ok(outcome)
}

/// Dispatch a DOM event to `frame.js_actor` and return whether `preventDefault()` was called.
#[allow(clippy::too_many_arguments)]
pub(super) fn dispatch_dom_event_to_frame(
    frame: &mut FrameState,
    target_slot: u32,
    target_gen: u32,
    event_type: &str,
    bubbles: bool,
    cancelable: bool,
    key: Option<&str>,
    fetch_cache: &Arc<FetchCacheMap>,
    local_storage: &mut HashMap<String, String>,
) -> bool {
    if frame.js_actor.is_none() {
        return false;
    }
    let url = frame.url.clone();
    let raf_mode = frame.js_raf_mode;
    let farbling_seed = frame.js_farbling_seed;
    let turn_state = take_frame_turn(frame, local_storage);
    let limits = JsLimits {
        allow_jit: frame.allow_jit,
        ..JsLimits::default()
    };
    let Some(actor) = frame.js_actor.as_mut() else {
        restore_turn_state(frame, local_storage, turn_state);
        return false;
    };
    let (returned, result) = actor.dispatch_dom_event(
        turn_state,
        target_slot,
        target_gen,
        event_type.to_owned(),
        bubbles,
        cancelable,
        key.map(str::to_owned),
        limits,
        Some(url),
        Arc::clone(fetch_cache),
        raf_mode,
        farbling_seed,
    );
    restore_turn_state(frame, local_storage, returned);
    match result {
        Ok(outcome) => {
            apply_turn_side_effects(frame, &outcome);
            outcome.default_prevented
        }
        Err(error) => {
            frame.last_script_error = Some(error.to_string());
            false
        }
    }
}

pub(super) fn elapsed_us(start: std::time::Instant) -> u32 {
    u32::try_from(start.elapsed().as_micros()).unwrap_or(u32::MAX)
}
const MAX_CONSOLE_LOGS: usize = 256;
fn extend_capped<T: Clone>(dst: &mut Vec<T>, src: &[T], cap: usize) {
    dst.extend(src.iter().cloned());
    if let Some(over) = dst.len().checked_sub(cap) {
        dst.drain(..over);
    }
}
pub(super) fn apply_turn_side_effects(frame: &mut FrameState, outcome: &JsRunOutcome) {
    use crate::js::focus_forms::MAX_DIALOG_EVENTS;
    extend_capped(
        &mut frame.pending_dialogs,
        &outcome.dialogs,
        MAX_DIALOG_EVENTS,
    );
    extend_capped(
        &mut frame.console_logs,
        &outcome.console_logs,
        MAX_CONSOLE_LOGS,
    );
    extend_capped(
        &mut frame.console_errors,
        &outcome.console_errors,
        MAX_CONSOLE_LOGS,
    );
    extend_capped(
        &mut frame.unhandled_rejections,
        &outcome.unhandled_rejections,
        MAX_CONSOLE_LOGS,
    );
    if let Some((x, y)) = outcome.scroll_to {
        (frame.viewport.scroll_x, frame.viewport.scroll_y) = (x.max(0.0), y.max(0.0));
    }
    apply_nav_outcome(frame, outcome);
    for &fid in &outcome.removed_frame_ids {
        if let Some(dropped_key) = frame.agent_pool.detach_frame(fid) {
            frame
                .port_table
                .close_agent_ports(&super::port_table::PortOwner::ChildAgent(dropped_key));
        }
    }
    frame
        .pending_cookie_writes
        .extend(outcome.cookie_writes.iter().cloned());
    extend_capped(
        &mut frame.pending_idb_ops,
        &outcome.idb_ops,
        axp_browser_ipc::MAX_IDB_OPS_PER_REPLY,
    );
    extend_capped(
        &mut frame.pending_realtime_commands,
        &outcome.realtime_commands,
        axp_browser_ipc::MAX_REALTIME_COMMANDS_PER_TICK,
    );
    for &id in &outcome.cancelled_fetch_ids {
        if !frame.pending_cancelled_fetch_ids.contains(&id) {
            frame.pending_cancelled_fetch_ids.push(id);
        }
        frame
            .pending_tick_subresources
            .retain(|h| h.request_id != Some(id));
    }
    let canvas_changed =
        !outcome.canvas_frames.is_empty() && frame.canvas_frames != outcome.canvas_frames;
    if canvas_changed {
        frame.canvas_frames.clone_from(&outcome.canvas_frames);
    }
    if outcome.dom_mutated || outcome.scroll_to.is_some() {
        frame.styles_dirty |= outcome.dom_mutated;
        frame.layout_dirty = true;
    }
    if outcome.dom_mutated || outcome.scroll_to.is_some() || canvas_changed {
        frame.mutation_seq = frame.mutation_seq.saturating_add(1);
        frame.cursor = frame.cursor.saturating_add(1);
    }
}
