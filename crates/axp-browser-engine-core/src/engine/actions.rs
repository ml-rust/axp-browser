//! DOM action validation, hit-testing, IME input, and activation POST generation.

use axp_browser_ipc::{RendererToHost, WireActionOp};
use url::Url;

use crate::dom::{NO_NODE, NodeKind, SlabDom};
use crate::error::CoreEngineError;
use crate::layout::{HitTestOutcome, compute_layout};

use super::frame_state::{
    FrameState, apply_script_to_frame, dispatch_dom_event_to_frame, normalized_origin,
    record_ime_sequence,
};
use super::renderer::CoreRenderer;

impl CoreRenderer {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn act(
        &mut self,
        frame_id: u64,
        origin_id: u64,
        document_epoch: u64,
        control_generation: u64,
        slot_index: u32,
        slot_generation: u32,
        op: WireActionOp,
    ) -> Result<RendererToHost, CoreEngineError> {
        if control_generation != self.live_control_generation {
            return Err(CoreEngineError::StaleControlGeneration {
                expected: self.live_control_generation,
                actual: control_generation,
            });
        }
        let (frame_url, mutation_seq) = {
            let frame = self
                .frames
                .get(&frame_id)
                .ok_or(CoreEngineError::UnknownFrame(frame_id))?;
            if let Some(rejection) = validate_act_target(
                frame,
                origin_id,
                document_epoch,
                slot_index,
                slot_generation,
            ) {
                return Ok(rejection);
            }
            (frame.url.clone(), frame.mutation_seq)
        };

        match op {
            WireActionOp::InputText { text } => self.apply_input_text(frame_id, slot_index, text),
            WireActionOp::Activate => self.apply_activate(frame_id, slot_index, &frame_url),
            WireActionOp::Focus => self.apply_focus(frame_id),
            WireActionOp::Scroll { dx, dy } => self.apply_scroll(frame_id, dx, dy),
        }
        .or_else(|err| match err {
            CoreEngineError::ActionRejected(msg) => Ok(RendererToHost::ActionOutcome {
                applied: false,
                mutation_seq,
                detail: Some(msg),
            }),
            other => Err(other),
        })
    }

    fn apply_focus(&mut self, frame_id: u64) -> Result<RendererToHost, CoreEngineError> {
        let frame = self
            .frames
            .get_mut(&frame_id)
            .ok_or(CoreEngineError::UnknownFrame(frame_id))?;
        frame.mutation_seq = frame.mutation_seq.saturating_add(1);
        frame.cursor = frame.cursor.saturating_add(1);
        Ok(RendererToHost::ActionOutcome {
            applied: true,
            mutation_seq: frame.mutation_seq,
            detail: None,
        })
    }

    fn apply_scroll(
        &mut self,
        frame_id: u64,
        dx: f32,
        dy: f32,
    ) -> Result<RendererToHost, CoreEngineError> {
        let frame = self
            .frames
            .get_mut(&frame_id)
            .ok_or(CoreEngineError::UnknownFrame(frame_id))?;
        frame.viewport.scroll_x = (frame.viewport.scroll_x + dx).max(0.0);
        frame.viewport.scroll_y = (frame.viewport.scroll_y + dy).max(0.0);
        frame.layout = compute_layout(&frame.dom, &frame.styles, frame.viewport);
        frame.mutation_seq = frame.mutation_seq.saturating_add(1);
        frame.cursor = frame.cursor.saturating_add(1);
        Ok(RendererToHost::ActionOutcome {
            applied: true,
            mutation_seq: frame.mutation_seq,
            detail: None,
        })
    }

    fn apply_input_text(
        &mut self,
        frame_id: u64,
        slot_index: u32,
        text: String,
    ) -> Result<RendererToHost, CoreEngineError> {
        let frame = self
            .frames
            .get_mut(&frame_id)
            .ok_or(CoreEngineError::UnknownFrame(frame_id))?;
        let Some(slot) = frame.dom.get(slot_index) else {
            return Err(CoreEngineError::ActionRejected(
                "target slot missing".to_owned(),
            ));
        };
        if !matches!(
            &slot.kind,
            NodeKind::Element { tag } if tag == "input" || tag == "textarea"
        ) {
            return Err(CoreEngineError::ActionRejected(
                "InputText requires an input or textarea node".to_owned(),
            ));
        }

        let slot_gen = slot.generation;
        frame.dom.set_value(slot_index, text.clone());
        record_ime_sequence(frame, &text);
        let origin = normalized_origin(&frame.url);
        let local_storage = self.local_storage_by_origin.entry(origin).or_default();
        let _ = dispatch_dom_event_to_frame(
            frame,
            slot_index,
            slot_gen,
            "input",
            true,
            false,
            None,
            &self.fetch_cache,
            local_storage,
        );
        let _ = dispatch_dom_event_to_frame(
            frame,
            slot_index,
            slot_gen,
            "change",
            true,
            false,
            None,
            &self.fetch_cache,
            local_storage,
        );
        frame.mutation_seq = frame.mutation_seq.saturating_add(1);
        frame.cursor = frame.cursor.saturating_add(1);
        Ok(RendererToHost::ActionOutcome {
            applied: true,
            mutation_seq: frame.mutation_seq,
            detail: Some("input applied with IME sequence".to_owned()),
        })
    }

    fn apply_activate(
        &mut self,
        frame_id: u64,
        slot_index: u32,
        frame_url: &str,
    ) -> Result<RendererToHost, CoreEngineError> {
        let (pending_post, slot_gen) = {
            let frame = self
                .frames
                .get(&frame_id)
                .ok_or(CoreEngineError::UnknownFrame(frame_id))?;
            check_activation_hit_test(frame, slot_index)?;
            let slot_gen = frame.dom.get(slot_index).map_or(0, |slot| slot.generation);
            (
                build_activation_post(frame, slot_index, frame_url)?,
                slot_gen,
            )
        };

        let frame = self
            .frames
            .get_mut(&frame_id)
            .ok_or(CoreEngineError::UnknownFrame(frame_id))?;
        let origin = normalized_origin(&frame.url);
        let local_storage = self.local_storage_by_origin.entry(origin).or_default();
        let onclick_src = frame
            .dom
            .get_checked(slot_index, slot_gen)
            .and_then(|node| node.attr("onclick"))
            .map(str::to_owned)
            .filter(|src| !src.trim().is_empty());
        if let Some(src) = onclick_src {
            let _ = apply_script_to_frame(frame, &src, &self.fetch_cache, local_storage);
        }
        let default_prevented = dispatch_dom_event_to_frame(
            frame,
            slot_index,
            slot_gen,
            "click",
            true,
            true,
            None,
            &self.fetch_cache,
            local_storage,
        );
        frame.mutation_seq = frame.mutation_seq.saturating_add(1);
        frame.cursor = frame.cursor.saturating_add(1);
        if !default_prevented && let Some((target_url, payload)) = pending_post {
            let payload_json = serde_json::to_string(&payload)
                .map_err(|e| CoreEngineError::Json(e.to_string()))?;
            return Ok(RendererToHost::HttpPostRequest {
                url: target_url,
                payload_json,
                mutation_seq: frame.mutation_seq,
            });
        }

        Ok(RendererToHost::ActionOutcome {
            applied: true,
            mutation_seq: frame.mutation_seq,
            detail: None,
        })
    }
}

fn validate_act_target(
    frame: &FrameState,
    origin_id: u64,
    document_epoch: u64,
    slot_index: u32,
    slot_generation: u32,
) -> Option<RendererToHost> {
    let detail = if frame.origin_id != origin_id || frame.document_epoch != document_epoch {
        Some("stale frame identity")
    } else if let Some(slot) = frame.dom.get_checked(slot_index, slot_generation) {
        if slot.disabled {
            Some("target node is disabled")
        } else if !frame.layout.is_rendered(slot_index) {
            Some("target node is hidden or not rendered")
        } else {
            None
        }
    } else {
        Some("stale or unknown slot generation")
    }?;
    Some(RendererToHost::ActionOutcome {
        applied: false,
        mutation_seq: frame.mutation_seq,
        detail: Some(detail.to_owned()),
    })
}

fn check_activation_hit_test(frame: &FrameState, slot_index: u32) -> Result<(), CoreEngineError> {
    let Some(bounds) = frame.layout.bounds(slot_index) else {
        return Err(CoreEngineError::ActionRejected(
            "target node has no layout box".to_owned(),
        ));
    };
    let cx = bounds[0] + bounds[2] * 0.5;
    let cy = bounds[1] + bounds[3] * 0.5;
    match frame.layout.hit_test_point(cx, cy) {
        HitTestOutcome::Hit { slot_index: hit } => {
            if hit == slot_index || is_descendant_of(&frame.dom, hit, slot_index) {
                Ok(())
            } else {
                Err(CoreEngineError::ActionRejected(format!(
                    "target occluded by node {hit}"
                )))
            }
        }
        HitTestOutcome::BlockedByInert {
            slot_index: blocker,
        } => Err(CoreEngineError::ActionRejected(format!(
            "target blocked by inert or disabled node {blocker}"
        ))),
        HitTestOutcome::Miss => Err(CoreEngineError::ActionRejected(
            "target hit test missed".to_owned(),
        )),
    }
}

fn is_descendant_of(dom: &SlabDom, candidate: u32, ancestor: u32) -> bool {
    let mut current = candidate;
    let mut hops = 0usize;
    while current != NO_NODE && hops < 512 {
        let Some(slot) = dom.get(current) else {
            return false;
        };
        if slot.parent == ancestor {
            return true;
        }
        current = slot.parent;
        hops = hops.saturating_add(1);
    }
    false
}

fn build_activation_post(
    frame: &FrameState,
    slot_index: u32,
    frame_url: &str,
) -> Result<Option<(String, serde_json::Value)>, CoreEngineError> {
    let base = Url::parse(frame_url).map_err(|e| CoreEngineError::InvalidUrl {
        url: frame_url.to_owned(),
        reason: e.to_string(),
    })?;

    if let Some(row_slot) = frame.dom.ancestor_with_attr(slot_index, "data-record-id")
        && let Some(record_id) = frame.dom.attr(row_slot, "data-record-id")
        && let Some(revision_token) = frame.dom.attr(row_slot, "data-revision-token")
    {
        let action_url = base
            .join("/b02/action")
            .map_err(|e| CoreEngineError::InvalidUrl {
                url: frame_url.to_owned(),
                reason: e.to_string(),
            })?;
        let payload = serde_json::json!({
            "record_id": record_id,
            "revision_token": revision_token,
        });
        return Ok(Some((action_url.to_string(), payload)));
    }

    if let Some(form_slot) = frame.dom.ancestor_with_tag(slot_index, "form") {
        let form_id = frame.dom.attr(form_slot, "id");
        let path = if form_id == Some("supplier-form") || base.path().starts_with("/b03") {
            "/b03/submit"
        } else {
            return Ok(None);
        };
        let submit_url = base.join(path).map_err(|e| CoreEngineError::InvalidUrl {
            url: frame_url.to_owned(),
            reason: e.to_string(),
        })?;
        let mut supplier_name = String::new();
        let mut notes = String::new();
        collect_form_fields(&frame.dom, form_slot, &mut supplier_name, &mut notes);
        let payload = serde_json::json!({
            "supplier_name": supplier_name,
            "notes": notes,
            "locale": "ms-MY",
            "events": frame.ime_events,
            "cancelled": frame.ime_cancelled,
        });
        return Ok(Some((submit_url.to_string(), payload)));
    }

    Ok(None)
}

fn collect_form_fields(
    dom: &SlabDom,
    form_slot: u32,
    supplier_name: &mut String,
    notes: &mut String,
) {
    let mut stack = vec![form_slot];
    while let Some(idx) = stack.pop() {
        let Some(slot) = dom.get(idx) else {
            continue;
        };
        if let Some(name) = slot.attr("name") {
            let val = slot.value.as_deref().unwrap_or_default();
            if name == "supplier_name" {
                *supplier_name = val.to_owned();
            } else if name == "notes" {
                *notes = val.to_owned();
            }
        }
        for &child in slot.children.iter().rev() {
            stack.push(child);
        }
    }
}
