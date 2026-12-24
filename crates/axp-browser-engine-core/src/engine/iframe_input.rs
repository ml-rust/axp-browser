//! Input routing into same-origin and cross-origin child `<iframe>` documents.

use std::collections::HashMap;
use std::sync::Arc;

use axp_browser_ipc::{WireInputEvent, WireInputOutcome};

use crate::css::compute_styles;
use crate::dom::SlabDom;
use crate::js::JsLimits;
use crate::layout::{HitTestOutcome, Viewport, compute_layout};

use super::agent_pool::{AgentKey, CrossAgentMessage};
use super::agent_routing::{
    child_agent_limits, drain_agent_messages, record_child_outcome, restore_agent_turn_state,
    sync_agent_local_storage, take_agent_turn_state,
};
use super::frame_state::{FetchCacheMap, FrameState};
use super::iframe_paint::iframe_content_box;

/// Attempt to route `event` into a cross-origin child `<iframe>`.
///
/// Returns `Some(outcome)` when handled by a child agent (so the parent MUST NOT receive it).
#[allow(clippy::too_many_arguments)]
pub(super) fn try_route_iframe_input(
    frame: &mut FrameState,
    event: &WireInputEvent,
    fetch_cache: &Arc<FetchCacheMap>,
    storage_store: &mut HashMap<(String, String), HashMap<String, String>>,
    pending_fetch_meta: &mut HashMap<
        u64,
        (crate::js::FetchCacheMode, Vec<(String, String)>, String),
    >,
) -> Option<WireInputOutcome> {
    match event {
        WireInputEvent::PointerMove { x, y } => {
            frame.last_pointer_xy = Some((*x, *y));
            None
        }
        WireInputEvent::PointerDown { x, y, button } => {
            frame.last_pointer_xy = Some((*x, *y));
            if *button == 0 {
                frame.ensure_layout_fresh();
                let px = *x as f32 + frame.viewport.scroll_x;
                let py = *y as f32 + frame.viewport.scroll_y;
                if let HitTestOutcome::Hit { slot_index } = frame.layout.hit_test_point(px, py)
                    && let Some(hit) = hit_test_iframe(frame, slot_index, px, py)
                    && let Some(routed) = route_pointer_to_child_agent(
                        frame,
                        &hit,
                        "focus",
                        false,
                        false,
                        true,
                        fetch_cache,
                        storage_store,
                        pending_fetch_meta,
                    )
                {
                    return Some(routed);
                }
            }
            frame.focused_frame_id = None;
            None
        }
        WireInputEvent::PointerUp { x, y, button } => {
            frame.last_pointer_xy = Some((*x, *y));
            if *button == 0 {
                frame.ensure_layout_fresh();
                let px = *x as f32 + frame.viewport.scroll_x;
                let py = *y as f32 + frame.viewport.scroll_y;
                if let HitTestOutcome::Hit { slot_index } = frame.layout.hit_test_point(px, py)
                    && let Some(hit) = hit_test_iframe(frame, slot_index, px, py)
                {
                    return route_pointer_to_child_agent(
                        frame,
                        &hit,
                        "click",
                        true,
                        true,
                        false,
                        fetch_cache,
                        storage_store,
                        pending_fetch_meta,
                    );
                }
            }
            None
        }
        WireInputEvent::TextInput { text } => route_key_or_text_to_focused_child(
            frame,
            "input",
            None,
            Some(text),
            fetch_cache,
            storage_store,
            pending_fetch_meta,
        ),
        WireInputEvent::KeyDown { key } => route_key_or_text_to_focused_child(
            frame,
            "keydown",
            Some(key),
            None,
            fetch_cache,
            storage_store,
            pending_fetch_meta,
        ),
        WireInputEvent::Wheel { dx, dy } => route_wheel_to_child_agent(frame, *dx, *dy),
    }
}

/// Resolved iframe hit target in child-local CSS coordinates.
pub(super) struct IframeHit {
    pub(super) child_frame_id: Option<u64>,
    pub(super) local_x: f32,
    pub(super) local_y: f32,
    pub(super) content_w: f32,
    pub(super) content_h: f32,
}

/// Check whether `(vp_x, vp_y)` hits a loaded `<iframe>` content box in `frame`.
pub(super) fn hit_test_iframe(
    frame: &FrameState,
    slot_index: u32,
    vp_x: f32,
    vp_y: f32,
) -> Option<IframeHit> {
    let slot = frame.dom.get(slot_index)?;
    if !slot.tag().is_some_and(|t| t.eq_ignore_ascii_case("iframe")) {
        return None;
    }
    let layout_box = frame.layout.get(slot_index)?;
    let content = iframe_content_box(layout_box, frame.styles.get(&slot_index));
    if !content.contains(vp_x, vp_y) {
        return None;
    }
    let child_frame_id = frame
        .frame_tree
        .frame_id_for_parent_slot(None, slot_index)
        .or_else(|| {
            frame
                .agent_pool
                .frame_id_for_iframe_slot(slot_index, slot.generation)
        });
    Some(IframeHit {
        child_frame_id,
        local_x: vp_x - content.x,
        local_y: vp_y - content.y,
        content_w: content.width,
        content_h: content.height,
    })
}

/// Route `PointerDown` / `PointerUp` into a cross-origin child agent.
///
/// Returns `Some(outcome)` when the hit landed inside a cross-origin iframe (so the parent
/// document MUST NOT receive the event), or `None` for non-cross-origin targets.
#[allow(clippy::too_many_arguments)]
pub(super) fn route_pointer_to_child_agent(
    frame: &mut FrameState,
    hit: &IframeHit,
    event_type: &str,
    bubbles: bool,
    cancelable: bool,
    update_focus: bool,
    fetch_cache: &Arc<FetchCacheMap>,
    storage_store: &mut HashMap<(String, String), HashMap<String, String>>,
    pending_fetch_meta: &mut HashMap<
        u64,
        (crate::js::FetchCacheMode, Vec<(String, String)>, String),
    >,
) -> Option<WireInputOutcome> {
    let child_fid = hit.child_frame_id?;
    let key = frame.agent_pool.key_for_frame(child_fid)?.clone();

    let (target_slot, target_gen) = {
        let agent = frame.agent_pool.get_agent(&key)?;
        let doc = agent.docs.get(&child_fid)?;
        let child_vp = Viewport {
            width: hit.content_w.max(1.0),
            height: hit.content_h.max(1.0),
            scroll_x: doc.scroll_x,
            scroll_y: doc.scroll_y,
        };
        let styles = compute_styles(&doc.dom);
        let layout = compute_layout(&doc.dom, &styles, child_vp);
        match layout.hit_test_point(hit.local_x + doc.scroll_x, hit.local_y + doc.scroll_y) {
            HitTestOutcome::Hit { slot_index } => {
                let slot_gen = doc.dom.get(slot_index).map_or(0, |s| s.generation);
                (slot_index, slot_gen)
            }
            HitTestOutcome::Miss | HitTestOutcome::BlockedByInert { .. } => {
                let body = doc
                    .dom
                    .iter_slots()
                    .find(|s| s.tag().is_some_and(|t| t.eq_ignore_ascii_case("body")))
                    .map_or(0, |s| s.slot_index);
                let slot_gen = doc.dom.get(body).map_or(0, |s| s.generation);
                (body, slot_gen)
            }
        }
    };

    if update_focus {
        frame.focused_frame_id = Some(child_fid);
        frame.focused_slot = None;
        frame.pointer_down_slot = None;
    }

    let limits = JsLimits {
        allow_jit: frame.allow_jit,
        ..JsLimits::default()
    };
    let child_limits = child_agent_limits(limits);
    let parent_tree = frame.frame_tree.clone();
    let raf_mode = frame.js_raf_mode;
    let farbling_seed = frame.js_farbling_seed;

    let mut outbound: Vec<CrossAgentMessage> = Vec::new();
    let mut ls_snap = None;
    let mut child_origin = String::new();
    let mut child_opaque = false;

    if let Some(agent) = frame.agent_pool.get_agent_mut(&key) {
        if let Some(doc) = agent.docs.get(&child_fid) {
            child_origin = doc.origin.clone();
            child_opaque = doc.opaque_origin;
        }
        let child_url = agent
            .docs
            .get(&child_fid)
            .map(|d| d.url.clone())
            .unwrap_or_default();
        agent
            .actor
            .record_user_activation(crate::js::monotonic_now_ms());
        let before_ls = agent.local_storage.clone();
        let turn_state = take_agent_turn_state(agent, &parent_tree);
        let (returned, result) = agent.actor.dispatch_dom_event(
            turn_state,
            target_slot,
            target_gen,
            event_type.to_owned(),
            bubbles,
            cancelable,
            None,
            child_limits,
            Some(child_url),
            Arc::clone(fetch_cache),
            raf_mode,
            farbling_seed,
        );
        restore_agent_turn_state(agent, returned);
        ls_snap = Some((before_ls, agent.local_storage.clone()));
        if let Ok(outcome) = result {
            record_child_outcome(
                frame,
                &child_origin,
                &outcome,
                pending_fetch_meta,
                &mut outbound,
            );
        }
    }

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
    if !outbound.is_empty() {
        drain_agent_messages(
            frame,
            &mut outbound,
            limits,
            fetch_cache,
            storage_store,
            pending_fetch_meta,
        );
    }

    frame.mutation_seq = frame.mutation_seq.saturating_add(1);
    frame.cursor = frame.cursor.saturating_add(1);
    Some(WireInputOutcome {
        applied: true,
        navigate_url: None,
        navigate_replace: false,
        mutation_seq: frame.mutation_seq,
        cursor: frame.cursor,
    })
}

/// Route `KeyDown` or `TextInput` to the currently focused cross-origin child frame, if any.
#[allow(clippy::too_many_arguments)]
pub(super) fn route_key_or_text_to_focused_child(
    frame: &mut FrameState,
    event_type: &str,
    key: Option<&str>,
    text: Option<&str>,
    fetch_cache: &Arc<FetchCacheMap>,
    storage_store: &mut HashMap<(String, String), HashMap<String, String>>,
    pending_fetch_meta: &mut HashMap<
        u64,
        (crate::js::FetchCacheMode, Vec<(String, String)>, String),
    >,
) -> Option<WireInputOutcome> {
    let child_fid = frame.focused_frame_id?;
    let key_id: AgentKey = frame.agent_pool.key_for_frame(child_fid)?.clone();

    let (target_slot, target_gen) = {
        let agent = frame.agent_pool.get_agent_mut(&key_id)?;
        let doc = agent.docs.get_mut(&child_fid)?;
        let input_slot = find_first_editable(&doc.dom)?;
        let slot_gen = doc.dom.get(input_slot).map_or(0, |s| s.generation);
        if let Some(txt) = text {
            let filtered: String = txt.chars().filter(|ch| !ch.is_control()).collect();
            if filtered.is_empty() {
                return Some(WireInputOutcome {
                    applied: false,
                    navigate_url: None,
                    navigate_replace: false,
                    mutation_seq: frame.mutation_seq,
                    cursor: frame.cursor,
                });
            }
            let mut val = doc
                .dom
                .get(input_slot)
                .and_then(|s| s.value.clone())
                .unwrap_or_default();
            val.push_str(&filtered);
            doc.dom.set_value(input_slot, val);
        } else if key == Some("Backspace") {
            let mut val = doc
                .dom
                .get(input_slot)
                .and_then(|s| s.value.clone())
                .unwrap_or_default();
            let _ = val.pop();
            doc.dom.set_value(input_slot, val);
        }
        (input_slot, slot_gen)
    };

    let limits = JsLimits {
        allow_jit: frame.allow_jit,
        ..JsLimits::default()
    };
    let child_limits = child_agent_limits(limits);
    let parent_tree = frame.frame_tree.clone();
    let raf_mode = frame.js_raf_mode;
    let farbling_seed = frame.js_farbling_seed;
    let mut outbound = Vec::new();
    let mut ls_snap = None;
    let mut child_origin = String::new();
    let mut child_opaque = false;

    if let Some(agent) = frame.agent_pool.get_agent_mut(&key_id) {
        if let Some(doc) = agent.docs.get(&child_fid) {
            child_origin = doc.origin.clone();
            child_opaque = doc.opaque_origin;
        }
        let child_url = agent
            .docs
            .get(&child_fid)
            .map(|d| d.url.clone())
            .unwrap_or_default();
        let before_ls = agent.local_storage.clone();
        let turn_state = take_agent_turn_state(agent, &parent_tree);
        let (returned, result) = agent.actor.dispatch_dom_event(
            turn_state,
            target_slot,
            target_gen,
            event_type.to_owned(),
            true,
            event_type == "keydown",
            key.map(str::to_owned),
            child_limits,
            Some(child_url),
            Arc::clone(fetch_cache),
            raf_mode,
            farbling_seed,
        );
        restore_agent_turn_state(agent, returned);
        ls_snap = Some((before_ls, agent.local_storage.clone()));
        if let Ok(outcome) = result {
            record_child_outcome(
                frame,
                &child_origin,
                &outcome,
                pending_fetch_meta,
                &mut outbound,
            );
        }
    }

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
    if !outbound.is_empty() {
        drain_agent_messages(
            frame,
            &mut outbound,
            limits,
            fetch_cache,
            storage_store,
            pending_fetch_meta,
        );
    }

    frame.mutation_seq = frame.mutation_seq.saturating_add(1);
    frame.cursor = frame.cursor.saturating_add(1);
    Some(WireInputOutcome {
        applied: true,
        navigate_url: None,
        navigate_replace: false,
        mutation_seq: frame.mutation_seq,
        cursor: frame.cursor,
    })
}

fn route_wheel_to_child_agent(
    frame: &mut FrameState,
    dx: f32,
    dy: f32,
) -> Option<WireInputOutcome> {
    let (px_u32, py_u32) = frame.last_pointer_xy?;
    frame.ensure_layout_fresh();
    let px = px_u32 as f32 + frame.viewport.scroll_x;
    let py = py_u32 as f32 + frame.viewport.scroll_y;
    let HitTestOutcome::Hit { slot_index } = frame.layout.hit_test_point(px, py) else {
        return None;
    };
    let hit = hit_test_iframe(frame, slot_index, px, py)?;
    let child_fid = hit.child_frame_id?;
    let key = frame.agent_pool.key_for_frame(child_fid)?.clone();
    let valid_dx = if dx.is_finite() { dx } else { 0.0 };
    let valid_dy = if dy.is_finite() { dy } else { 0.0 };
    let scrolled = {
        let agent = frame.agent_pool.get_agent_mut(&key)?;
        let doc = agent.docs.get_mut(&child_fid)?;
        let vp = Viewport {
            width: hit.content_w.max(1.0),
            height: hit.content_h.max(1.0),
            scroll_x: doc.scroll_x,
            scroll_y: doc.scroll_y,
        };
        let styles = compute_styles(&doc.dom);
        let layout = compute_layout(&doc.dom, &styles, vp);
        let (content_w, content_h) =
            layout
                .boxes()
                .iter()
                .fold((0.0_f32, 0.0_f32), |(mw, mh), b| {
                    let right = b.bounds.x + b.bounds.width;
                    let bottom = b.bounds.y + b.bounds.height;
                    (
                        if right.is_finite() { mw.max(right) } else { mw },
                        if bottom.is_finite() {
                            mh.max(bottom)
                        } else {
                            mh
                        },
                    )
                });
        let max_sx = (content_w - vp.width).max(0.0);
        let max_sy = (content_h - vp.height).max(0.0);
        let next_x = (doc.scroll_x + valid_dx).clamp(0.0, max_sx);
        let next_y = (doc.scroll_y + valid_dy).clamp(0.0, max_sy);
        if next_x == doc.scroll_x && next_y == doc.scroll_y {
            false
        } else {
            doc.scroll_x = next_x;
            doc.scroll_y = next_y;
            true
        }
    };
    if !scrolled {
        return None;
    }
    frame.mutation_seq = frame.mutation_seq.saturating_add(1);
    frame.cursor = frame.cursor.saturating_add(1);
    Some(WireInputOutcome {
        applied: true,
        navigate_url: None,
        navigate_replace: false,
        mutation_seq: frame.mutation_seq,
        cursor: frame.cursor,
    })
}

fn find_first_editable(dom: &SlabDom) -> Option<u32> {
    dom.iter_slots()
        .find(|s| {
            !s.disabled
                && s.tag().is_some_and(|t| {
                    t.eq_ignore_ascii_case("input") || t.eq_ignore_ascii_case("textarea")
                })
        })
        .map(|s| s.slot_index)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dom::parse_html_chunked;
    use crate::engine::CoreRenderer;
    use crate::engine::agent_pool::HostedAgentDoc;
    use crate::js::ImportMap;
    use axp_browser_ipc::RendererToHost;

    #[test]
    fn wheel_scrolls_child_iframe_and_bubbles_at_scroll_end() {
        let mut renderer = CoreRenderer::new();
        let parent_html = r#"<!doctype html><body style="margin:0"><iframe style="width:200px;height:120px;border:0;display:block"></iframe><div style="height:2000px">tall</div></body>"#;
        let reply = renderer
            .open_url(1, "https://a.example/top", Some(parent_html), Vec::new())
            .expect("open parent");
        let fid = match reply {
            RendererToHost::Navigated { frame_id, .. } => frame_id,
            other => panic!("unexpected: {other:?}"),
        };
        let frame = renderer.frames.get_mut(&fid).expect("frame");
        let iframe_slot = frame
            .dom
            .iter_slots()
            .find(|s| s.tag().is_some_and(|t| t.eq_ignore_ascii_case("iframe")))
            .expect("iframe slot");
        let (slot_idx, slot_gen) = (iframe_slot.slot_index, iframe_slot.generation);
        let (child_fid, local_doc_id) =
            frame.frame_tree.resolve_or_attach_child(None, slot_idx, "");
        frame.frame_tree.update_navigation(
            child_fid,
            "https://b.example/child",
            "https://b.example",
            false,
            true,
        );
        frame.frame_tree.detach_local_doc(child_fid);
        let child_dom = parse_html_chunked(
            r#"<!doctype html><body style="margin:0"><div style="height:400px">tall</div></body>"#,
        );
        let key = AgentKey::Origin("https://b.example".to_owned());
        frame
            .agent_pool
            .attach_doc(
                key.clone(),
                HostedAgentDoc {
                    frame_id: child_fid,
                    doc_id: Some(local_doc_id),
                    iframe_slot: slot_idx,
                    generation: slot_gen,
                    url: "https://b.example/child".to_owned(),
                    origin: "https://b.example".to_owned(),
                    opaque_origin: false,
                    allow_scripts: true,
                    epoch: 2,
                    dom: child_dom,
                    scroll_x: 0.0,
                    scroll_y: 0.0,
                    session_storage: HashMap::new(),
                    pending_cookie_writes: Vec::new(),
                    module_sources: Arc::new(HashMap::new()),
                    import_map: Arc::new(ImportMap::default()),
                },
            )
            .expect("attach child");

        let _ = renderer.handle_input_event(fid, WireInputEvent::PointerMove { x: 40, y: 40 });
        let _ = renderer.handle_input_event(fid, WireInputEvent::Wheel { dx: 0.0, dy: 100.0 });
        let f = renderer.frames.get(&fid).expect("frame");
        let doc = f
            .agent_pool
            .get_agent(&key)
            .and_then(|a| a.docs.get(&child_fid))
            .expect("child doc");
        assert!((doc.scroll_y - 100.0).abs() < 0.01);
        assert_eq!(f.viewport.scroll_y, 0.0);

        let _ = renderer.handle_input_event(fid, WireInputEvent::Wheel { dx: 0.0, dy: 500.0 });
        let f = renderer.frames.get(&fid).expect("frame");
        let doc = f
            .agent_pool
            .get_agent(&key)
            .and_then(|a| a.docs.get(&child_fid))
            .expect("child doc");
        assert!((doc.scroll_y - 280.0).abs() < 0.01);
        assert_eq!(f.viewport.scroll_y, 0.0);

        let _ = renderer.handle_input_event(fid, WireInputEvent::Wheel { dx: 0.0, dy: 150.0 });
        let f = renderer.frames.get(&fid).expect("frame");
        assert!((f.viewport.scroll_y - 150.0).abs() < 0.01);
    }
}
