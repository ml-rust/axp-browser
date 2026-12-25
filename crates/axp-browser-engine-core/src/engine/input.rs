//! Interactive pointer, wheel, keyboard, and text input dispatch for [`CoreRenderer`].

use std::sync::Arc;

use axp_browser_ipc::{RendererToHost, WireInputEvent, WireInputOutcome};
use url::Url;

use crate::css::{MediaEnv, compute_styles_with_state};
use crate::dom::{NO_NODE, NodeKind, NodeSlot, SlabDom};
use crate::error::CoreEngineError;
use crate::layout::{HitTestOutcome, compute_layout};

use super::frame_state::{
    FetchCacheMap, FrameState, apply_script_to_frame, dispatch_dom_event_to_frame,
    normalized_origin, record_ime_sequence,
};
use super::renderer::CoreRenderer;

impl CoreRenderer {
    /// Dispatch a live interactive input event against `frame_id`.
    pub fn handle_input_event(
        &mut self,
        frame_id: u64,
        event: WireInputEvent,
    ) -> Result<RendererToHost, CoreEngineError> {
        let frame = self
            .frames
            .get_mut(&frame_id)
            .ok_or(CoreEngineError::UnknownFrame(frame_id))?;
        let key = (
            super::frame_state::schemeful_site(&frame.url),
            normalized_origin(&frame.url),
        );
        if let Some(routed) = super::iframe_input::try_route_iframe_input(
            frame,
            &event,
            &self.fetch_cache,
            &mut self.local_storage_by_origin,
            &mut self.pending_fetch_meta,
        ) {
            return Ok(RendererToHost::InputOutcome(routed));
        }
        let local_storage = self.local_storage_by_origin.entry(key).or_default();
        let outcome = match event {
            WireInputEvent::PointerMove { x, y } => handle_pointer_move(frame, x, y),
            WireInputEvent::PointerDown { x, y, button } => {
                handle_pointer_down(frame, x, y, button)
            }
            WireInputEvent::PointerUp { x, y, button } => {
                handle_pointer_up(frame, x, y, button, &self.fetch_cache, local_storage)
            }
            WireInputEvent::Wheel { dx, dy } => handle_wheel(frame, dx, dy),
            WireInputEvent::TextInput { text } => {
                handle_text_input(frame, &text, &self.fetch_cache, local_storage)
            }
            WireInputEvent::KeyDown { key } => {
                handle_key_down(frame, &key, &self.fetch_cache, local_storage)
            }
        };
        Ok(RendererToHost::InputOutcome(outcome))
    }
}

fn unchanged_outcome(frame: &FrameState) -> WireInputOutcome {
    WireInputOutcome {
        applied: false,
        navigate_url: None,
        navigate_replace: false,
        mutation_seq: frame.mutation_seq,
        cursor: frame.cursor,
    }
}

fn bump_version(frame: &mut FrameState) {
    frame.mutation_seq = frame.mutation_seq.saturating_add(1);
    frame.cursor = frame.cursor.saturating_add(1);
}

fn hit_test_viewport(frame: &mut FrameState, x: u32, y: u32) -> HitTestOutcome {
    frame.ensure_layout_fresh();
    let px = x as f32 + frame.viewport.scroll_x;
    let py = y as f32 + frame.viewport.scroll_y;
    frame.layout.hit_test_point(px, py)
}

fn restyle_for_interaction(frame: &mut FrameState) {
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
    bump_version(frame);
}

fn handle_pointer_move(frame: &mut FrameState, x: u32, y: u32) -> WireInputOutcome {
    let next_hover = match hit_test_viewport(frame, x, y) {
        HitTestOutcome::Hit { slot_index } => frame
            .dom
            .get(slot_index)
            .map(|slot| (slot_index, slot.generation)),
        HitTestOutcome::Miss | HitTestOutcome::BlockedByInert { .. } => None,
    };
    if next_hover == frame.hovered_slot {
        return unchanged_outcome(frame);
    }
    frame.hovered_slot = next_hover;
    restyle_for_interaction(frame);
    WireInputOutcome {
        applied: true,
        navigate_url: None,
        navigate_replace: false,
        mutation_seq: frame.mutation_seq,
        cursor: frame.cursor,
    }
}

fn handle_pointer_down(frame: &mut FrameState, x: u32, y: u32, button: u8) -> WireInputOutcome {
    if button != 0 {
        return unchanged_outcome(frame);
    }
    if let Some(actor) = frame.js_actor.as_mut() {
        actor.record_user_activation(crate::js::monotonic_now_ms());
    }
    match hit_test_viewport(frame, x, y) {
        HitTestOutcome::Hit { slot_index } => {
            let Some(slot_gen) = frame.dom.get(slot_index).map(|slot| slot.generation) else {
                let changed =
                    frame.focused_slot.take().is_some() || frame.pointer_down_slot.take().is_some();
                if changed {
                    restyle_for_interaction(frame);
                }
                return unchanged_outcome(frame);
            };
            let focus_target = find_editable_ancestor(&frame.dom, slot_index)
                .and_then(|idx| frame.dom.get(idx).map(|slot| (idx, slot.generation)))
                .unwrap_or((slot_index, slot_gen));
            let changed = frame.focused_slot != Some(focus_target)
                || frame.pointer_down_slot != Some((slot_index, slot_gen));
            frame.focused_slot = Some(focus_target);
            frame.pointer_down_slot = Some((slot_index, slot_gen));
            if changed {
                restyle_for_interaction(frame);
            }
            WireInputOutcome {
                applied: true,
                navigate_url: None,
                navigate_replace: false,
                mutation_seq: frame.mutation_seq,
                cursor: frame.cursor,
            }
        }
        HitTestOutcome::Miss | HitTestOutcome::BlockedByInert { .. } => {
            let changed =
                frame.focused_slot.take().is_some() || frame.pointer_down_slot.take().is_some();
            if changed {
                restyle_for_interaction(frame);
            }
            WireInputOutcome {
                applied: changed,
                navigate_url: None,
                navigate_replace: false,
                mutation_seq: frame.mutation_seq,
                cursor: frame.cursor,
            }
        }
    }
}

fn handle_pointer_up(
    frame: &mut FrameState,
    x: u32,
    y: u32,
    button: u8,
    fetch_cache: &Arc<FetchCacheMap>,
    local_storage: &mut std::collections::HashMap<String, String>,
) -> WireInputOutcome {
    if button != 0 {
        return unchanged_outcome(frame);
    }
    let Some((down_slot, down_gen)) = frame.pointer_down_slot.take() else {
        return unchanged_outcome(frame);
    };
    let HitTestOutcome::Hit {
        slot_index: up_slot,
    } = hit_test_viewport(frame, x, y)
    else {
        restyle_for_interaction(frame);
        return unchanged_outcome(frame);
    };
    if frame.dom.get_checked(down_slot, down_gen).is_none() {
        restyle_for_interaction(frame);
        return unchanged_outcome(frame);
    }

    let same_target = up_slot == down_slot
        || shared_interactive_ancestor(&frame.dom, down_slot, up_slot).is_some();
    if !same_target {
        restyle_for_interaction(frame);
        return unchanged_outcome(frame);
    }

    let prev_seq = frame.mutation_seq;
    let mut applied = false;
    let mut focus_changed = false;
    let mut navigate_url = None;
    let mut navigate_replace = false;
    frame.pending_navigation = None;

    if let Some(editable_idx) = find_editable_ancestor(&frame.dom, up_slot)
        && let Some(slot) = frame.dom.get(editable_idx)
    {
        let next_focus = (editable_idx, slot.generation);
        focus_changed = frame.focused_slot != Some(next_focus);
        frame.focused_slot = Some(next_focus);
        applied = true;
    }

    let up_gen = frame
        .dom
        .get(up_slot)
        .map_or(down_gen, |slot| slot.generation);

    if let Some(onclick_src) = find_attr_ancestor(&frame.dom, up_slot, "onclick") {
        let _ = apply_script_to_frame(frame, &onclick_src, fetch_cache, local_storage);
        applied = true;
    }

    let click_prevented = dispatch_dom_event_to_frame(
        frame,
        up_slot,
        up_gen,
        "click",
        true,
        true,
        None,
        fetch_cache,
        local_storage,
    );
    if frame.js_actor.is_some() {
        applied = true;
    }

    if focus_changed || frame.mutation_seq == prev_seq {
        restyle_for_interaction(frame);
    }

    if !click_prevented
        && let Some(anchor_idx) = frame.dom.ancestor_with_tag(up_slot, "a")
        && let Some(href) = frame.dom.attr(anchor_idx, "href")
        && let Some(resolved) = resolve_navigation_url(&frame.url, href)
    {
        navigate_url = Some(resolved);
        applied = true;
    } else if let Some((url, replace)) = frame.pending_navigation.take() {
        navigate_url = Some(url);
        navigate_replace = replace;
        applied = true;
    }

    WireInputOutcome {
        applied,
        navigate_url,
        navigate_replace,
        mutation_seq: frame.mutation_seq,
        cursor: frame.cursor,
    }
}

fn handle_wheel(frame: &mut FrameState, dx: f32, dy: f32) -> WireInputOutcome {
    frame.ensure_layout_fresh();
    let valid_dx = if dx.is_finite() { dx } else { 0.0 };
    let valid_dy = if dy.is_finite() { dy } else { 0.0 };
    let (content_w, content_h) =
        frame
            .layout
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
    let max_scroll_x = (content_w - frame.viewport.width).max(0.0);
    let max_scroll_y = (content_h - frame.viewport.height).max(0.0);
    let next_x = (frame.viewport.scroll_x + valid_dx).clamp(0.0, max_scroll_x);
    let next_y = (frame.viewport.scroll_y + valid_dy).clamp(0.0, max_scroll_y);
    if next_x == frame.viewport.scroll_x && next_y == frame.viewport.scroll_y {
        return unchanged_outcome(frame);
    }
    frame.viewport.scroll_x = next_x;
    frame.viewport.scroll_y = next_y;
    frame.layout = compute_layout(&frame.dom, &frame.styles, frame.viewport);
    bump_version(frame);
    WireInputOutcome {
        applied: true,
        navigate_url: None,
        navigate_replace: false,
        mutation_seq: frame.mutation_seq,
        cursor: frame.cursor,
    }
}

fn handle_text_input(
    frame: &mut FrameState,
    text: &str,
    fetch_cache: &Arc<FetchCacheMap>,
    local_storage: &mut std::collections::HashMap<String, String>,
) -> WireInputOutcome {
    let filtered: String = text.chars().filter(|ch| !ch.is_control()).collect();
    if filtered.is_empty() {
        return unchanged_outcome(frame);
    }
    let Some((slot_index, slot_gen)) = frame.focused_slot else {
        return unchanged_outcome(frame);
    };
    let Some(kind) = editable_kind(&frame.dom, slot_index, slot_gen) else {
        return unchanged_outcome(frame);
    };
    let oninput = frame
        .dom
        .get(slot_index)
        .and_then(|slot| slot.attr("oninput"))
        .map(str::to_owned);

    match kind {
        EditableKind::FormControl => {
            let mut next = frame
                .dom
                .get(slot_index)
                .and_then(|slot| slot.value.clone())
                .unwrap_or_default();
            next.push_str(&filtered);
            frame.dom.set_value(slot_index, next);
            record_ime_sequence(frame, &filtered);
            bump_version(frame);
        }
        EditableKind::ContentEditable => {
            append_text_to_contenteditable(&mut frame.dom, slot_index, &filtered);
            restyle_for_interaction(frame);
        }
    }

    if let Some(script) = oninput {
        let _ = apply_script_to_frame(frame, &script, fetch_cache, local_storage);
    }

    let _ = dispatch_dom_event_to_frame(
        frame,
        slot_index,
        slot_gen,
        "input",
        true,
        false,
        None,
        fetch_cache,
        local_storage,
    );

    WireInputOutcome {
        applied: true,
        navigate_url: None,
        navigate_replace: false,
        mutation_seq: frame.mutation_seq,
        cursor: frame.cursor,
    }
}

fn handle_key_down(
    frame: &mut FrameState,
    key: &str,
    fetch_cache: &Arc<FetchCacheMap>,
    local_storage: &mut std::collections::HashMap<String, String>,
) -> WireInputOutcome {
    if let Some(actor) = frame.js_actor.as_mut() {
        actor.record_user_activation(crate::js::monotonic_now_ms());
    }
    if let Some((slot_index, slot_gen)) = frame.focused_slot {
        let prevented = dispatch_dom_event_to_frame(
            frame,
            slot_index,
            slot_gen,
            "keydown",
            true,
            true,
            Some(key),
            fetch_cache,
            local_storage,
        );
        if prevented {
            return WireInputOutcome {
                applied: true,
                navigate_url: None,
                navigate_replace: false,
                mutation_seq: frame.mutation_seq,
                cursor: frame.cursor,
            };
        }
    }
    match key {
        "Backspace" => handle_backspace(frame, fetch_cache, local_storage),
        "Enter" => handle_enter(frame, fetch_cache, local_storage),
        "Tab" => handle_tab(frame),
        _ => unchanged_outcome(frame),
    }
}

fn handle_backspace(
    frame: &mut FrameState,
    fetch_cache: &Arc<FetchCacheMap>,
    local_storage: &mut std::collections::HashMap<String, String>,
) -> WireInputOutcome {
    let Some((slot_index, slot_gen)) = frame.focused_slot else {
        return unchanged_outcome(frame);
    };
    let Some(kind) = editable_kind(&frame.dom, slot_index, slot_gen) else {
        return unchanged_outcome(frame);
    };
    let oninput = frame
        .dom
        .get(slot_index)
        .and_then(|slot| slot.attr("oninput"))
        .map(str::to_owned);

    let changed = match kind {
        EditableKind::FormControl => {
            let mut value = frame
                .dom
                .get(slot_index)
                .and_then(|slot| slot.value.clone())
                .unwrap_or_default();
            if value.pop().is_some() {
                frame.dom.set_value(slot_index, value);
                bump_version(frame);
                true
            } else {
                false
            }
        }
        EditableKind::ContentEditable => {
            if pop_char_from_contenteditable(&mut frame.dom, slot_index) {
                restyle_for_interaction(frame);
                true
            } else {
                false
            }
        }
    };

    if changed && let Some(script) = oninput {
        let _ = apply_script_to_frame(frame, &script, fetch_cache, local_storage);
    }
    if changed {
        let _ = dispatch_dom_event_to_frame(
            frame,
            slot_index,
            slot_gen,
            "input",
            true,
            false,
            None,
            fetch_cache,
            local_storage,
        );
    }

    WireInputOutcome {
        applied: changed,
        navigate_url: None,
        navigate_replace: false,
        mutation_seq: frame.mutation_seq,
        cursor: frame.cursor,
    }
}

fn handle_enter(
    frame: &mut FrameState,
    fetch_cache: &Arc<FetchCacheMap>,
    local_storage: &mut std::collections::HashMap<String, String>,
) -> WireInputOutcome {
    let Some((slot_index, slot_gen)) = frame.focused_slot else {
        return unchanged_outcome(frame);
    };
    let Some(kind) = editable_kind(&frame.dom, slot_index, slot_gen) else {
        return unchanged_outcome(frame);
    };
    match kind {
        EditableKind::ContentEditable => {
            let oninput = frame
                .dom
                .get(slot_index)
                .and_then(|slot| slot.attr("oninput"))
                .map(str::to_owned);
            append_text_to_contenteditable(&mut frame.dom, slot_index, "\n");
            restyle_for_interaction(frame);
            if let Some(script) = oninput {
                let _ = apply_script_to_frame(frame, &script, fetch_cache, local_storage);
            }
            WireInputOutcome {
                applied: true,
                navigate_url: None,
                navigate_replace: false,
                mutation_seq: frame.mutation_seq,
                cursor: frame.cursor,
            }
        }
        EditableKind::FormControl => {
            let is_input = frame
                .dom
                .get(slot_index)
                .and_then(NodeSlot::tag)
                .is_some_and(|tag| tag.eq_ignore_ascii_case("input"));
            if !is_input {
                return unchanged_outcome(frame);
            }
            frame.pending_navigation = None;
            let _ = dispatch_dom_event_to_frame(
                frame,
                slot_index,
                slot_gen,
                "change",
                true,
                false,
                None,
                fetch_cache,
                local_storage,
            );
            let (navigate_url, navigate_replace) = match resolve_get_form_action(frame, slot_index)
            {
                Some(url) => (Some(url), false),
                None => frame
                    .pending_navigation
                    .take()
                    .map_or((None, false), |(u, r)| (Some(u), r)),
            };
            WireInputOutcome {
                applied: navigate_url.is_some(),
                navigate_url,
                navigate_replace,
                mutation_seq: frame.mutation_seq,
                cursor: frame.cursor,
            }
        }
    }
}

fn handle_tab(frame: &mut FrameState) -> WireInputOutcome {
    let candidates: Vec<(u32, u32)> = frame
        .dom
        .iter_slots()
        .filter(|slot| is_interactive_slot(slot) && !slot.disabled)
        .map(|slot| (slot.slot_index, slot.generation))
        .collect();
    if candidates.is_empty() {
        return unchanged_outcome(frame);
    }
    let next = match frame
        .focused_slot
        .and_then(|cur| candidates.iter().position(|c| *c == cur))
    {
        Some(idx) => candidates[(idx + 1) % candidates.len()],
        None => candidates[0],
    };
    let changed = frame.focused_slot != Some(next);
    frame.focused_slot = Some(next);
    if changed {
        restyle_for_interaction(frame);
    }
    WireInputOutcome {
        applied: changed,
        navigate_url: None,
        navigate_replace: false,
        mutation_seq: frame.mutation_seq,
        cursor: frame.cursor,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EditableKind {
    FormControl,
    ContentEditable,
}

fn is_contenteditable_attr(slot: &NodeSlot) -> bool {
    slot.attr("contenteditable").is_some_and(|val| {
        let trimmed = val.trim();
        trimmed.is_empty()
            || trimmed.eq_ignore_ascii_case("true")
            || trimmed.eq_ignore_ascii_case("plaintext-only")
    })
}

fn is_interactive_slot(slot: &NodeSlot) -> bool {
    if is_contenteditable_attr(slot) || slot.attr("onclick").is_some() {
        return true;
    }
    slot.tag().is_some_and(|tag| {
        tag.eq_ignore_ascii_case("a")
            || tag.eq_ignore_ascii_case("button")
            || tag.eq_ignore_ascii_case("input")
            || tag.eq_ignore_ascii_case("textarea")
    })
}

fn editable_kind(dom: &SlabDom, slot_index: u32, slot_gen: u32) -> Option<EditableKind> {
    let slot = dom.get_checked(slot_index, slot_gen)?;
    if slot.disabled {
        return None;
    }
    if slot.tag().is_some_and(|tag| {
        tag.eq_ignore_ascii_case("input") || tag.eq_ignore_ascii_case("textarea")
    }) {
        return Some(EditableKind::FormControl);
    }
    if is_contenteditable_attr(slot) {
        return Some(EditableKind::ContentEditable);
    }
    None
}

fn find_editable_ancestor(dom: &SlabDom, start: u32) -> Option<u32> {
    let mut current = start;
    let mut hops = 0usize;
    while current != NO_NODE && hops < 512 {
        let slot = dom.get(current)?;
        if editable_kind(dom, current, slot.generation).is_some() {
            return Some(current);
        }
        current = slot.parent;
        hops = hops.saturating_add(1);
    }
    None
}

fn find_attr_ancestor(dom: &SlabDom, start: u32, name: &str) -> Option<String> {
    let idx = dom.ancestor_with_attr(start, name)?;
    dom.attr(idx, name)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn interactive_ancestors(dom: &SlabDom, start: u32) -> Vec<u32> {
    let mut out = Vec::new();
    let mut current = start;
    let mut hops = 0usize;
    while current != NO_NODE && hops < 512 {
        let Some(slot) = dom.get(current) else {
            break;
        };
        if is_interactive_slot(slot) {
            out.push(current);
        }
        current = slot.parent;
        hops = hops.saturating_add(1);
    }
    out
}

fn shared_interactive_ancestor(dom: &SlabDom, a: u32, b: u32) -> Option<u32> {
    let a_anc = interactive_ancestors(dom, a);
    let b_anc = interactive_ancestors(dom, b);
    a_anc.into_iter().find(|idx| b_anc.contains(idx))
}

fn append_text_to_contenteditable(dom: &mut SlabDom, slot_index: u32, text: &str) {
    let last_child = dom
        .get(slot_index)
        .and_then(|slot| slot.children.last().copied());
    if let Some(child_idx) = last_child
        && let Some(child) = dom.get_mut(child_idx)
        && let NodeKind::Text(ref mut existing) = child.kind
    {
        existing.push_str(text);
        return;
    }
    let text_slot = dom.alloc_slot(NodeKind::Text(text.to_owned()), Vec::new());
    dom.append_child(slot_index, text_slot);
}

const MAX_WALK_DEPTH: usize = 512;

fn pop_char_from_contenteditable(dom: &mut SlabDom, slot_index: u32) -> bool {
    let Some(root_children) = dom.get(slot_index).map(|slot| slot.children.clone()) else {
        return false;
    };
    let mut stack: Vec<(u32, usize)> = root_children.into_iter().map(|c| (c, 1)).collect();
    while let Some((child_idx, depth)) = stack.pop() {
        let Some(child) = dom.get_mut(child_idx) else {
            continue;
        };
        match &mut child.kind {
            NodeKind::Text(existing) => {
                if existing.pop().is_some() {
                    return true;
                }
            }
            NodeKind::Element { .. } if depth < MAX_WALK_DEPTH => {
                let nested: Vec<u32> = child.children.clone();
                for nested_idx in nested {
                    stack.push((nested_idx, depth + 1));
                }
            }
            NodeKind::Element { .. }
            | NodeKind::Document
            | NodeKind::ShadowRoot { .. }
            | NodeKind::CDataSection(_)
            | NodeKind::Comment(_)
            | NodeKind::ProcessingInstruction { .. } => {}
        }
    }
    false
}

fn resolve_navigation_url(base_url: &str, raw_href: &str) -> Option<String> {
    let trimmed = raw_href.trim();
    if trimmed.is_empty() || trimmed.starts_with('#') {
        return None;
    }
    let resolved = Url::parse(base_url).ok()?.join(trimmed).ok()?;
    matches!(resolved.scheme(), "http" | "https" | "about").then(|| resolved.to_string())
}

fn resolve_get_form_action(frame: &FrameState, input_slot: u32) -> Option<String> {
    let form_slot = frame.dom.ancestor_with_tag(input_slot, "form")?;
    let method = frame
        .dom
        .attr(form_slot, "method")
        .unwrap_or("get")
        .trim()
        .to_ascii_lowercase();
    if method != "get" {
        return None;
    }
    let raw_action = frame.dom.attr(form_slot, "action").unwrap_or(&frame.url);
    let mut target = Url::parse(&frame.url).ok()?.join(raw_action.trim()).ok()?;
    if !matches!(target.scheme(), "http" | "https") {
        return None;
    }
    let pairs = collect_get_form_pairs(&frame.dom, form_slot);
    if !pairs.is_empty() {
        target.query_pairs_mut().clear().extend_pairs(pairs);
    }
    Some(target.to_string())
}

fn collect_get_form_pairs(dom: &SlabDom, form_slot: u32) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut stack = vec![form_slot];
    while let Some(idx) = stack.pop() {
        let Some(slot) = dom.get(idx) else {
            continue;
        };
        if slot
            .tag()
            .is_some_and(|t| t.eq_ignore_ascii_case("input") || t.eq_ignore_ascii_case("textarea"))
            && let Some(name) = slot.attr("name")
            && !name.is_empty()
        {
            let value = slot.value.clone().unwrap_or_default();
            out.push((name.to_owned(), value));
        }
        for &child in slot.children.iter().rev() {
            stack.push(child);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn open_test_frame(html: &str) -> (CoreRenderer, u64) {
        let mut renderer = CoreRenderer::new();
        let reply = renderer
            .open_url(1, "https://example.test/page", Some(html), Vec::new())
            .expect("open url");
        let frame_id = match reply {
            RendererToHost::Navigated { frame_id, .. } => frame_id,
            other => panic!("unexpected reply: {other:?}"),
        };
        (renderer, frame_id)
    }

    fn center_of_tag(renderer: &CoreRenderer, frame_id: u64, tag: &str) -> (u32, u32) {
        let dom = renderer.dom(frame_id).expect("dom");
        let layout = renderer.layout(frame_id).expect("layout");
        let slot = dom
            .iter_slots()
            .find(|s| s.tag().is_some_and(|t| t.eq_ignore_ascii_case(tag)))
            .expect("element present");
        let bounds = layout.bounds(slot.slot_index).expect("layout bounds");
        (
            (bounds[0] + bounds[2] * 0.5).round() as u32,
            (bounds[1] + bounds[3] * 0.5).round() as u32,
        )
    }

    fn send_input(
        renderer: &mut CoreRenderer,
        frame_id: u64,
        ev: WireInputEvent,
    ) -> WireInputOutcome {
        match renderer.handle_input_event(frame_id, ev).expect("input ok") {
            RendererToHost::InputOutcome(outcome) => outcome,
            other => panic!("unexpected reply: {other:?}"),
        }
    }

    #[test]
    fn link_click_returns_resolved_navigate_url() {
        let (mut renderer, fid) = open_test_frame(
            r#"<!doctype html><html><body><a href="/next" style="display:block;width:120px;height:40px">Next</a></body></html>"#,
        );
        let (x, y) = center_of_tag(&renderer, fid, "a");
        let down = send_input(
            &mut renderer,
            fid,
            WireInputEvent::PointerDown { x, y, button: 0 },
        );
        assert!(down.applied);
        let up = send_input(
            &mut renderer,
            fid,
            WireInputEvent::PointerUp { x, y, button: 0 },
        );
        assert!(up.applied);
        assert_eq!(
            up.navigate_url.as_deref(),
            Some("https://example.test/next")
        );
    }

    #[test]
    fn input_typing_and_backspace_update_value() {
        let (mut renderer, fid) = open_test_frame(
            r#"<!doctype html><html><body><input type="text" style="width:160px;height:30px"></body></html>"#,
        );
        let (x, y) = center_of_tag(&renderer, fid, "input");
        send_input(
            &mut renderer,
            fid,
            WireInputEvent::PointerDown { x, y, button: 0 },
        );
        send_input(
            &mut renderer,
            fid,
            WireInputEvent::PointerUp { x, y, button: 0 },
        );

        let typed = send_input(
            &mut renderer,
            fid,
            WireInputEvent::TextInput {
                text: "hi!".to_owned(),
            },
        );
        assert!(typed.applied);
        let back = send_input(
            &mut renderer,
            fid,
            WireInputEvent::KeyDown {
                key: "Backspace".to_owned(),
            },
        );
        assert!(back.applied);

        let val = renderer
            .dom(fid)
            .expect("dom")
            .iter_slots()
            .find(|s| s.tag() == Some("input"))
            .and_then(|s| s.value.clone());
        assert_eq!(val.as_deref(), Some("hi"));
    }

    #[test]
    fn contenteditable_typing_enter_and_backspace_update_text() {
        let (mut renderer, fid) = open_test_frame(
            r#"<!doctype html><html><body><div contenteditable="true" style="width:200px;height:60px">a</div></body></html>"#,
        );
        let (x, y) = center_of_tag(&renderer, fid, "div");
        send_input(
            &mut renderer,
            fid,
            WireInputEvent::PointerDown { x, y, button: 0 },
        );
        send_input(
            &mut renderer,
            fid,
            WireInputEvent::PointerUp { x, y, button: 0 },
        );

        send_input(
            &mut renderer,
            fid,
            WireInputEvent::TextInput {
                text: "bc".to_owned(),
            },
        );
        send_input(
            &mut renderer,
            fid,
            WireInputEvent::KeyDown {
                key: "Enter".to_owned(),
            },
        );
        send_input(
            &mut renderer,
            fid,
            WireInputEvent::KeyDown {
                key: "Backspace".to_owned(),
            },
        );

        let text = renderer
            .dom(fid)
            .expect("dom")
            .iter_slots()
            .find(|s| s.tag() == Some("div"))
            .map(|s| renderer.dom(fid).expect("dom").text_content(s.slot_index));
        assert_eq!(text.as_deref(), Some("abc"));
    }

    #[test]
    fn wheel_scroll_updates_viewport_and_bumps_cursor() {
        let (mut renderer, fid) = open_test_frame(
            r#"<!doctype html><html><body><div style="height:2000px">tall</div></body></html>"#,
        );
        let before = renderer.layout(fid).expect("layout").viewport().scroll_y;
        let outcome = send_input(
            &mut renderer,
            fid,
            WireInputEvent::Wheel { dx: 0.0, dy: 120.0 },
        );
        assert!(outcome.applied);
        let after = renderer.layout(fid).expect("layout").viewport().scroll_y;
        assert!((after - (before + 120.0)).abs() < f32::EPSILON);
    }

    #[test]
    fn inline_onclick_runs_script_and_mutates_dom() {
        let (mut renderer, fid) = open_test_frame(
            r#"<!doctype html><html><body><button onclick="document.getElementById('out').textContent='clicked'" style="width:100px;height:40px">Go</button><p id="out">idle</p></body></html>"#,
        );
        let (x, y) = center_of_tag(&renderer, fid, "button");
        send_input(
            &mut renderer,
            fid,
            WireInputEvent::PointerDown { x, y, button: 0 },
        );
        let up = send_input(
            &mut renderer,
            fid,
            WireInputEvent::PointerUp { x, y, button: 0 },
        );
        assert!(up.applied);

        let out_text = renderer
            .dom(fid)
            .expect("dom")
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .map(|s| renderer.dom(fid).expect("dom").text_content(s.slot_index));
        assert_eq!(out_text.as_deref(), Some("clicked"));
    }

    #[test]
    fn text_input_filters_control_characters() {
        let (mut renderer, fid) = open_test_frame(
            r#"<!doctype html><html><body><input type="text" style="width:160px;height:30px"></body></html>"#,
        );
        let (x, y) = center_of_tag(&renderer, fid, "input");
        send_input(
            &mut renderer,
            fid,
            WireInputEvent::PointerDown { x, y, button: 0 },
        );
        send_input(
            &mut renderer,
            fid,
            WireInputEvent::PointerUp { x, y, button: 0 },
        );

        let only_ctl = send_input(
            &mut renderer,
            fid,
            WireInputEvent::TextInput {
                text: "\x00\x1b\r\n".to_owned(),
            },
        );
        assert!(!only_ctl.applied);

        let mixed = send_input(
            &mut renderer,
            fid,
            WireInputEvent::TextInput {
                text: "a\x00b\nc".to_owned(),
            },
        );
        assert!(mixed.applied);
        let val = renderer
            .dom(fid)
            .expect("dom")
            .iter_slots()
            .find(|s| s.tag() == Some("input"))
            .and_then(|s| s.value.clone());
        assert_eq!(val.as_deref(), Some("abc"));
    }

    #[test]
    fn wheel_scroll_clamps_to_document_bounds() {
        let (mut renderer, fid) = open_test_frame(
            r#"<!doctype html><html><body><div style="height:2000px">tall</div></body></html>"#,
        );
        let outcome = send_input(
            &mut renderer,
            fid,
            WireInputEvent::Wheel {
                dx: 5000.0,
                dy: 50_000.0,
            },
        );
        assert!(outcome.applied);
        let layout = renderer.layout(fid).expect("layout");
        let vp = layout.viewport();
        let max_y = layout
            .boxes()
            .iter()
            .map(|b| b.bounds.y + b.bounds.height)
            .fold(0.0_f32, f32::max)
            - vp.height;
        assert!(vp.scroll_y <= max_y.max(0.0) + f32::EPSILON);
        assert_eq!(vp.scroll_x, 0.0);
    }

    #[test]
    fn contenteditable_backspace_walks_nested_elements_in_reverse() {
        let (mut renderer, fid) = open_test_frame(
            r#"<!doctype html><html><body><div contenteditable="true" style="width:200px;height:60px">a<span>bc</span></div></body></html>"#,
        );
        let (x, y) = center_of_tag(&renderer, fid, "div");
        send_input(
            &mut renderer,
            fid,
            WireInputEvent::PointerDown { x, y, button: 0 },
        );
        send_input(
            &mut renderer,
            fid,
            WireInputEvent::PointerUp { x, y, button: 0 },
        );

        let back = send_input(
            &mut renderer,
            fid,
            WireInputEvent::KeyDown {
                key: "Backspace".to_owned(),
            },
        );
        assert!(back.applied);
        let text = renderer
            .dom(fid)
            .expect("dom")
            .iter_slots()
            .find(|s| s.tag() == Some("div"))
            .map(|s| renderer.dom(fid).expect("dom").text_content(s.slot_index));
        assert_eq!(text.as_deref(), Some("ab"));
    }
}
