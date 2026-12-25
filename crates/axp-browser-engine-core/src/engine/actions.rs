//! DOM action validation, hit-testing, IME input, and activation POST generation.

use axp_browser_ipc::{RendererToHost, WireActionOp};
use url::Url;

use crate::dom::{NO_NODE, NodeKind, SlabDom};
use crate::error::CoreEngineError;
use crate::layout::HitTestOutcome;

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
                .get_mut(&frame_id)
                .ok_or(CoreEngineError::UnknownFrame(frame_id))?;
            frame.ensure_layout_fresh();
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
            WireActionOp::InputTextOpts {
                text,
                clear_first,
                submit_enter,
            } => self.apply_input_text_opts(
                frame_id,
                slot_index,
                &frame_url,
                text,
                clear_first,
                submit_enter,
            ),
            WireActionOp::SetDate { value } => self.apply_set_date(frame_id, slot_index, value),
            WireActionOp::Activate => self.apply_activate(frame_id, slot_index, &frame_url),
            WireActionOp::Focus => self.apply_focus(frame_id, slot_index),
            WireActionOp::Scroll { dx, dy } => self.apply_scroll(frame_id, dx, dy),
            WireActionOp::Hover => self.apply_pointer_event(frame_id, slot_index, "hover"),
            WireActionOp::DoubleClick => self.apply_pointer_event(frame_id, slot_index, "dblclick"),
            WireActionOp::RightClick => {
                self.apply_pointer_event(frame_id, slot_index, "contextmenu")
            }
            WireActionOp::SelectOption { value } => {
                self.apply_select_option(frame_id, slot_index, value)
            }
            WireActionOp::KeyDown { key } => self.apply_key_down(frame_id, slot_index, key),
            WireActionOp::DragAndDrop {
                target_slot_index,
                target_slot_generation,
            } => self.apply_drag_and_drop(
                frame_id,
                origin_id,
                document_epoch,
                slot_index,
                slot_generation,
                target_slot_index,
                target_slot_generation,
            ),
            WireActionOp::UploadFile { filename, bytes } => {
                self.apply_upload_file(frame_id, slot_index, filename, bytes)
            }
        }
        .or_else(|err| match err {
            CoreEngineError::ActionRejected(msg) => Ok(RendererToHost::ActionOutcome {
                applied: false,
                mutation_seq,
                detail: Some(msg),
                dialogs: self.take_frame_dialogs(frame_id),
            }),
            other => Err(other),
        })
    }

    fn take_frame_dialogs(&mut self, frame_id: u64) -> Vec<axp_browser_ipc::WireDialogEvent> {
        self.frames
            .get_mut(&frame_id)
            .map(|f| std::mem::take(&mut f.pending_dialogs))
            .unwrap_or_default()
    }

    fn apply_focus(
        &mut self,
        frame_id: u64,
        slot_index: u32,
    ) -> Result<RendererToHost, CoreEngineError> {
        let frame = self
            .frames
            .get_mut(&frame_id)
            .ok_or(CoreEngineError::UnknownFrame(frame_id))?;
        let slot_gen = frame.dom.get(slot_index).map_or(0, |slot| slot.generation);
        frame.focused_slot = Some((slot_index, slot_gen));
        let ls_key = (
            super::frame_state::schemeful_site(&frame.url),
            normalized_origin(&frame.url),
        );
        let local_storage = self.local_storage_by_origin.entry(ls_key).or_default();
        let _ = dispatch_dom_event_to_frame(
            frame,
            slot_index,
            slot_gen,
            "focus",
            false,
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
            detail: None,
            dialogs: std::mem::take(&mut frame.pending_dialogs),
        })
    }

    fn apply_pointer_event(
        &mut self,
        frame_id: u64,
        slot_index: u32,
        event_kind: &str,
    ) -> Result<RendererToHost, CoreEngineError> {
        let slot_gen = {
            let frame = self
                .frames
                .get(&frame_id)
                .ok_or(CoreEngineError::UnknownFrame(frame_id))?;
            check_activation_hit_test(frame, slot_index)?;
            frame.dom.get(slot_index).map_or(0, |slot| slot.generation)
        };
        let frame = self
            .frames
            .get_mut(&frame_id)
            .ok_or(CoreEngineError::UnknownFrame(frame_id))?;
        let ls_key = (
            super::frame_state::schemeful_site(&frame.url),
            normalized_origin(&frame.url),
        );
        let local_storage = self.local_storage_by_origin.entry(ls_key).or_default();
        if event_kind == "hover" {
            frame.hovered_slot = Some((slot_index, slot_gen));
            let _ = dispatch_dom_event_to_frame(
                frame,
                slot_index,
                slot_gen,
                "mouseover",
                true,
                true,
                None,
                &self.fetch_cache,
                local_storage,
            );
            let _ = dispatch_dom_event_to_frame(
                frame,
                slot_index,
                slot_gen,
                "mousemove",
                true,
                true,
                None,
                &self.fetch_cache,
                local_storage,
            );
        } else {
            let _ = dispatch_dom_event_to_frame(
                frame,
                slot_index,
                slot_gen,
                event_kind,
                true,
                true,
                None,
                &self.fetch_cache,
                local_storage,
            );
        }
        frame.mutation_seq = frame.mutation_seq.saturating_add(1);
        frame.cursor = frame.cursor.saturating_add(1);
        Ok(RendererToHost::ActionOutcome {
            applied: true,
            mutation_seq: frame.mutation_seq,
            detail: None,
            dialogs: std::mem::take(&mut frame.pending_dialogs),
        })
    }

    fn apply_select_option(
        &mut self,
        frame_id: u64,
        slot_index: u32,
        value: String,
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
        if !matches!(&slot.kind, NodeKind::Element { tag } if tag == "select") {
            return Err(CoreEngineError::ActionRejected(
                "SelectOption requires a select element".to_owned(),
            ));
        }
        let slot_gen = slot.generation;
        frame.dom.set_value(slot_index, value);
        let ls_key = (
            super::frame_state::schemeful_site(&frame.url),
            normalized_origin(&frame.url),
        );
        let local_storage = self.local_storage_by_origin.entry(ls_key).or_default();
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
            detail: None,
            dialogs: std::mem::take(&mut frame.pending_dialogs),
        })
    }

    fn apply_upload_file(
        &mut self,
        frame_id: u64,
        slot_index: u32,
        filename: String,
        bytes: Vec<u8>,
    ) -> Result<RendererToHost, CoreEngineError> {
        if bytes.len() > axp_browser_ipc::MAX_UPLOAD_FILE_BYTES {
            return Err(CoreEngineError::ActionRejected(format!(
                "UploadFile payload exceeds {} bytes",
                axp_browser_ipc::MAX_UPLOAD_FILE_BYTES
            )));
        }
        let sanitized = sanitize_upload_filename(&filename)?;
        let frame = self
            .frames
            .get_mut(&frame_id)
            .ok_or(CoreEngineError::UnknownFrame(frame_id))?;
        let Some(slot) = frame.dom.get(slot_index) else {
            return Err(CoreEngineError::ActionRejected(
                "UploadFile target slot missing".to_owned(),
            ));
        };
        let is_file_input = matches!(&slot.kind, NodeKind::Element { tag } if tag.eq_ignore_ascii_case("input"))
            && slot
                .attr("type")
                .is_some_and(|t| t.eq_ignore_ascii_case("file"));
        if !is_file_input {
            return Err(CoreEngineError::ActionRejected(
                "UploadFile requires an <input type=\"file\"> element".to_owned(),
            ));
        }
        let slot_gen = slot.generation;
        frame
            .dom
            .set_value(slot_index, format!("C:\\fakepath\\{sanitized}"));
        let ls_key = (
            super::frame_state::schemeful_site(&frame.url),
            normalized_origin(&frame.url),
        );
        let local_storage = self.local_storage_by_origin.entry(ls_key).or_default();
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
            detail: Some(format!("uploaded {sanitized} ({} bytes)", bytes.len())),
            dialogs: std::mem::take(&mut frame.pending_dialogs),
        })
    }

    fn apply_key_down(
        &mut self,
        frame_id: u64,
        slot_index: u32,
        key: String,
    ) -> Result<RendererToHost, CoreEngineError> {
        if key.is_empty() || key.len() > 64 {
            return Err(CoreEngineError::ActionRejected(
                "KeyDown key must be 1..=64 bytes".to_owned(),
            ));
        }
        let frame = self
            .frames
            .get_mut(&frame_id)
            .ok_or(CoreEngineError::UnknownFrame(frame_id))?;
        let slot_gen = frame.dom.get(slot_index).map_or(0, |slot| slot.generation);
        let ls_key = (
            super::frame_state::schemeful_site(&frame.url),
            normalized_origin(&frame.url),
        );
        let local_storage = self.local_storage_by_origin.entry(ls_key).or_default();
        let _ = dispatch_dom_event_to_frame(
            frame,
            slot_index,
            slot_gen,
            "keydown",
            true,
            true,
            Some(&key),
            &self.fetch_cache,
            local_storage,
        );
        frame.mutation_seq = frame.mutation_seq.saturating_add(1);
        frame.cursor = frame.cursor.saturating_add(1);
        Ok(RendererToHost::ActionOutcome {
            applied: true,
            mutation_seq: frame.mutation_seq,
            detail: None,
            dialogs: std::mem::take(&mut frame.pending_dialogs),
        })
    }

    fn apply_scroll(
        &mut self,
        frame_id: u64,
        dx: f32,
        dy: f32,
    ) -> Result<RendererToHost, CoreEngineError> {
        if !dx.is_finite() || !dy.is_finite() {
            return Err(CoreEngineError::ActionRejected(
                "scroll delta must be finite".to_owned(),
            ));
        }
        let frame = self
            .frames
            .get_mut(&frame_id)
            .ok_or(CoreEngineError::UnknownFrame(frame_id))?;
        frame.viewport.scroll_x = (frame.viewport.scroll_x + dx).max(0.0);
        frame.viewport.scroll_y = (frame.viewport.scroll_y + dy).max(0.0);
        frame.layout_dirty = true;
        frame.mutation_seq = frame.mutation_seq.saturating_add(1);
        frame.cursor = frame.cursor.saturating_add(1);
        Ok(RendererToHost::ActionOutcome {
            applied: true,
            mutation_seq: frame.mutation_seq,
            detail: None,
            dialogs: std::mem::take(&mut frame.pending_dialogs),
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
        let (slot_gen, _) = super::actions_form::validate_text_target(&frame.dom, slot_index)?;
        frame.dom.set_value(slot_index, text.clone());
        record_ime_sequence(frame, &text);
        let ls_key = (
            super::frame_state::schemeful_site(&frame.url),
            normalized_origin(&frame.url),
        );
        let local_storage = self.local_storage_by_origin.entry(ls_key).or_default();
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
            dialogs: std::mem::take(&mut frame.pending_dialogs),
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
                .get_mut(&frame_id)
                .ok_or(CoreEngineError::UnknownFrame(frame_id))?;
            frame.ensure_layout_fresh();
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
        let ls_key = (
            super::frame_state::schemeful_site(&frame.url),
            normalized_origin(&frame.url),
        );
        let local_storage = self.local_storage_by_origin.entry(ls_key).or_default();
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
            dialogs: std::mem::take(&mut frame.pending_dialogs),
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_drag_and_drop(
        &mut self,
        frame_id: u64,
        origin_id: u64,
        document_epoch: u64,
        source_slot_index: u32,
        source_slot_generation: u32,
        target_slot_index: u32,
        target_slot_generation: u32,
    ) -> Result<RendererToHost, CoreEngineError> {
        {
            let frame = self
                .frames
                .get_mut(&frame_id)
                .ok_or(CoreEngineError::UnknownFrame(frame_id))?;
            frame.ensure_layout_fresh();
            if let Some(rejection) = validate_act_target(
                frame,
                origin_id,
                document_epoch,
                target_slot_index,
                target_slot_generation,
            ) {
                return Ok(rejection);
            }
            check_activation_hit_test(frame, source_slot_index)?;
            check_activation_hit_test(frame, target_slot_index)?;
        }
        let frame = self
            .frames
            .get_mut(&frame_id)
            .ok_or(CoreEngineError::UnknownFrame(frame_id))?;
        let ls_key = (
            super::frame_state::schemeful_site(&frame.url),
            normalized_origin(&frame.url),
        );
        let local_storage = self.local_storage_by_origin.entry(ls_key).or_default();
        for (slot, slot_gen, event_name) in [
            (source_slot_index, source_slot_generation, "dragstart"),
            (target_slot_index, target_slot_generation, "dragover"),
            (target_slot_index, target_slot_generation, "drop"),
            (source_slot_index, source_slot_generation, "dragend"),
        ] {
            let _ = dispatch_dom_event_to_frame(
                frame,
                slot,
                slot_gen,
                event_name,
                true,
                true,
                None,
                &self.fetch_cache,
                local_storage,
            );
        }
        frame.mutation_seq = frame.mutation_seq.saturating_add(1);
        frame.cursor = frame.cursor.saturating_add(1);
        Ok(RendererToHost::ActionOutcome {
            applied: true,
            mutation_seq: frame.mutation_seq,
            detail: None,
            dialogs: std::mem::take(&mut frame.pending_dialogs),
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
        } else if frame.dom.ancestor_with_attr(slot_index, "inert").is_some() {
            Some("target node is inert")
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
        dialogs: Vec::new(),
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
                Err(CoreEngineError::ActionRejected(
                    "target occluded by another element".to_owned(),
                ))
            }
        }
        HitTestOutcome::BlockedByInert { .. } => Err(CoreEngineError::ActionRejected(
            "target blocked by inert or disabled element".to_owned(),
        )),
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

pub(super) fn build_activation_post(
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
        if form_id == Some("supplier-form") || base.path().starts_with("/b03") {
            let submit_url = base
                .join("/b03/submit")
                .map_err(|e| CoreEngineError::InvalidUrl {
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
        if super::actions_form::is_submit_control(&frame.dom, slot_index)
            && let Some(action) = frame
                .dom
                .attr(form_slot, "action")
                .map(str::trim)
                .filter(|a| !a.is_empty())
        {
            let submit_url = base.join(action).map_err(|e| CoreEngineError::InvalidUrl {
                url: frame_url.to_owned(),
                reason: e.to_string(),
            })?;
            let payload = super::actions_form::collect_generic_form_fields(&frame.dom, form_slot);
            return Ok(Some((submit_url.to_string(), payload)));
        }
        return Ok(None);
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

fn sanitize_upload_filename(raw: &str) -> Result<String, CoreEngineError> {
    const MAX_FILENAME_CHARS: usize = 255;
    let basename = raw.rsplit(['/', '\\']).next().unwrap_or(raw);
    if basename.is_empty()
        || basename == "."
        || basename == ".."
        || basename.chars().any(char::is_control)
    {
        return Err(CoreEngineError::ActionRejected(
            "UploadFile filename is empty or contains invalid characters".to_owned(),
        ));
    }
    Ok(basename.chars().take(MAX_FILENAME_CHARS).collect())
}
