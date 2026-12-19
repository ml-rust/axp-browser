//! `CoreRenderer` state machine and framed IPC `serve_loop`.

use std::collections::HashMap;

use axp_browser_ipc::{
    FramedTransport, HostToRenderer, IpcError, RendererToHost, WireActionOp, WireObservation,
    WireResponse,
};
use serde::{Deserialize, Serialize};
use url::Url;

use crate::css::{StyleMap, compute_styles};
use crate::dom::{NO_NODE, NodeKind, SlabDom, parse_html_chunked};
use crate::error::CoreEngineError;
use crate::js::{
    JsLimits, JsRunOutcome, eval_script_on_dom_with_partial, execute_document_scripts_with_partial,
};
use crate::layout::{HitTestOutcome, LayoutTree, Viewport, compute_layout};
use crate::project::{find_wire_refs_with_layout, project_snapshot_with_layout};
use crate::subresource::SubresourceBuffer;

/// Canonical IME or input trace event recorded during `InputText`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImeTraceEvent {
    /// Event type (`compositionstart`, `compositionupdate`, `compositionend`, `beforeinput`, `input`).
    #[serde(rename = "type")]
    pub event_type: String,
    /// Event payload text.
    pub data: String,
    /// Monotonic sequence number within the frame.
    pub seq: u64,
}

#[derive(Debug)]
struct FrameState {
    tab_id: u64,
    frame_id: u64,
    origin_id: u64,
    document_epoch: u64,
    url: String,
    mutation_seq: u64,
    cursor: u64,
    dom: SlabDom,
    styles: StyleMap,
    layout: LayoutTree,
    viewport: Viewport,
    ime_events: Vec<ImeTraceEvent>,
    ime_seq: u64,
    ime_cancelled: bool,
    last_script_error: Option<String>,
}

/// Core HTML5/DOM renderer serving host commands over `FramedTransport`.
pub struct CoreRenderer {
    frames: HashMap<u64, FrameState>,
    next_frame_id: u64,
    next_origin_id: u64,
    live_control_generation: u64,
    subresources: SubresourceBuffer,
}

impl Default for CoreRenderer {
    fn default() -> Self {
        Self::new()
    }
}

impl CoreRenderer {
    /// Create a new socket-free `CoreRenderer`.
    #[must_use]
    pub fn new() -> Self {
        Self {
            frames: HashMap::new(),
            next_frame_id: 0,
            next_origin_id: 0,
            live_control_generation: 0,
            subresources: SubresourceBuffer::default(),
        }
    }

    /// Return the current live control generation enforced by the renderer.
    #[must_use]
    pub fn live_control_generation(&self) -> u64 {
        self.live_control_generation
    }

    /// Return the number of currently active frames retained by the renderer.
    #[must_use]
    pub fn active_frame_count(&self) -> usize {
        self.frames.len()
    }

    /// Return a reference to the active `SlabDom` for `frame_id`.
    #[must_use]
    pub fn dom(&self, frame_id: u64) -> Option<&SlabDom> {
        self.frames.get(&frame_id).map(|f| &f.dom)
    }

    /// Return a reference to the computed `StyleMap` for `frame_id`.
    #[must_use]
    pub fn styles(&self, frame_id: u64) -> Option<&StyleMap> {
        self.frames.get(&frame_id).map(|f| &f.styles)
    }

    /// Return a reference to the computed `LayoutTree` for `frame_id`.
    #[must_use]
    pub fn layout(&self, frame_id: u64) -> Option<&LayoutTree> {
        self.frames.get(&frame_id).map(|f| &f.layout)
    }

    /// Return recorded IME trace events for `frame_id`.
    #[must_use]
    pub fn ime_events(&self, frame_id: u64) -> Option<&[ImeTraceEvent]> {
        self.frames.get(&frame_id).map(|f| f.ime_events.as_slice())
    }

    /// Return the most recent inline script error recorded during navigation for `frame_id`.
    #[must_use]
    pub fn last_script_error(&self, frame_id: u64) -> Option<&str> {
        self.frames
            .get(&frame_id)
            .and_then(|f| f.last_script_error.as_deref())
    }

    /// Evaluate a JavaScript snippet against `frame_id` and refresh styles and layout on mutation.
    pub fn eval_script(
        &mut self,
        frame_id: u64,
        source: &str,
    ) -> Result<JsRunOutcome, CoreEngineError> {
        let frame = self
            .frames
            .get_mut(&frame_id)
            .ok_or(CoreEngineError::UnknownFrame(frame_id))?;
        let (outcome, err) =
            eval_script_on_dom_with_partial(&mut frame.dom, source, JsLimits::default());
        if let Some((x, y)) = outcome.scroll_to {
            frame.viewport.scroll_x = x.max(0.0);
            frame.viewport.scroll_y = y.max(0.0);
        }
        if outcome.dom_mutated || outcome.scroll_to.is_some() {
            frame.styles = compute_styles(&frame.dom);
            frame.layout = compute_layout(&frame.dom, &frame.styles, frame.viewport);
            frame.mutation_seq = frame.mutation_seq.saturating_add(1);
            frame.cursor = frame.cursor.saturating_add(1);
        }
        if let Some(error) = err {
            frame.last_script_error = Some(error.to_string());
            return Err(error);
        }
        Ok(outcome)
    }

    /// Perform the renderer IPC handshake and serve requests until transport close.
    pub async fn serve_loop(
        &mut self,
        mut transport: FramedTransport,
        build_id: &str,
    ) -> Result<(), CoreEngineError> {
        transport
            .handshake_renderer(build_id)
            .await
            .map_err(map_ipc)?;
        loop {
            let request = match transport.recv_request().await {
                Ok(req) => req,
                Err(IpcError::TransportClosed) => return Ok(()),
                Err(err) => return Err(map_ipc(err)),
            };
            let reply = self.handle_command(request.command).await;
            let response = WireResponse {
                request_id: request.request_id,
                reply,
            };
            if let Err(err) = transport.send_response(&response).await {
                if matches!(err, IpcError::TransportClosed) {
                    return Ok(());
                }
                return Err(map_ipc(err));
            }
        }
    }

    /// Dispatch a single host IPC command against this renderer and return its reply.
    pub async fn handle_command(&mut self, command: HostToRenderer) -> RendererToHost {
        let result = match command {
            HostToRenderer::OpenUrl { tab_id, url, html } => {
                self.open_url(tab_id, &url, html.as_deref())
            }
            HostToRenderer::Navigate {
                tab_id,
                frame_id,
                url,
                html,
            } => self.navigate(tab_id, frame_id, &url, html.as_deref()),
            HostToRenderer::Watermark { frame_id } => self.watermark(frame_id),
            HostToRenderer::Observe {
                frame_id,
                since_cursor,
                max_nodes,
            } => self.observe(frame_id, since_cursor, max_nodes),
            HostToRenderer::Find {
                frame_id,
                query,
                limit,
            } => self.find(frame_id, &query, limit),
            HostToRenderer::Act {
                frame_id,
                origin_id,
                document_epoch,
                control_generation,
                slot_index,
                slot_generation,
                op,
            } => {
                self.act(
                    frame_id,
                    origin_id,
                    document_epoch,
                    control_generation,
                    slot_index,
                    slot_generation,
                    op,
                )
                .await
            }
            HostToRenderer::PushControlGeneration { control_generation } => {
                if control_generation > self.live_control_generation {
                    self.live_control_generation = control_generation;
                }
                Ok(RendererToHost::ControlGenAck {
                    control_generation: self.live_control_generation,
                })
            }
            HostToRenderer::Capture {
                frame_id,
                max_width,
                max_height,
            } => self.capture(frame_id, max_width, max_height),
            HostToRenderer::Close { tab_id } => {
                self.frames.retain(|_, frame| frame.tab_id != tab_id);
                Ok(RendererToHost::Closed { tab_id })
            }
            HostToRenderer::SubresourceHeaders {
                stream_id,
                status,
                headers,
                total_len,
            } => Ok(self
                .subresources
                .record_headers(stream_id, status, headers, total_len)),
            HostToRenderer::SubresourceChunk {
                stream_id,
                seq,
                bytes,
                eof,
            } => Ok(self.subresources.append_chunk(stream_id, seq, bytes, eof)),
        };

        result.unwrap_or_else(error_to_reply)
    }

    fn open_url(
        &mut self,
        tab_id: u64,
        url: &str,
        html: Option<&str>,
    ) -> Result<RendererToHost, CoreEngineError> {
        let html = html.ok_or_else(|| CoreEngineError::InvalidUrl {
            url: url.to_owned(),
            reason: "renderer requires pre-fetched HTML from host".to_owned(),
        })?;
        let (dom, viewport, styles, layout, last_script_error) = build_document_state(html);
        self.next_frame_id = self.next_frame_id.saturating_add(1);
        self.next_origin_id = self.next_origin_id.saturating_add(1);
        let frame_id = self.next_frame_id;
        let origin_id = self.next_origin_id;
        let frame = FrameState {
            tab_id,
            frame_id,
            origin_id,
            document_epoch: 1,
            url: url.to_owned(),
            mutation_seq: 1,
            cursor: 1,
            dom,
            styles,
            layout,
            viewport,
            ime_events: Vec::new(),
            ime_seq: 0,
            ime_cancelled: false,
            last_script_error,
        };
        self.frames.insert(frame_id, frame);
        Ok(RendererToHost::Navigated {
            tab_id,
            frame_id,
            origin_id,
            document_epoch: 1,
            url: url.to_owned(),
        })
    }

    fn navigate(
        &mut self,
        tab_id: u64,
        frame_id: u64,
        url: &str,
        html: Option<&str>,
    ) -> Result<RendererToHost, CoreEngineError> {
        if !self.frames.contains_key(&frame_id) {
            return Err(CoreEngineError::UnknownFrame(frame_id));
        }
        let html = html.ok_or_else(|| CoreEngineError::InvalidUrl {
            url: url.to_owned(),
            reason: "renderer requires pre-fetched HTML from host".to_owned(),
        })?;
        let (dom, viewport, styles, layout, last_script_error) = build_document_state(html);
        self.next_origin_id = self.next_origin_id.saturating_add(1);
        let origin_id = self.next_origin_id;
        let frame = self
            .frames
            .get_mut(&frame_id)
            .ok_or(CoreEngineError::UnknownFrame(frame_id))?;
        frame.tab_id = tab_id;
        frame.origin_id = origin_id;
        frame.document_epoch = frame.document_epoch.saturating_add(1);
        frame.url = url.to_owned();
        frame.mutation_seq = 1;
        frame.cursor = frame.cursor.saturating_add(1);
        frame.dom = dom;
        frame.styles = styles;
        frame.layout = layout;
        frame.viewport = viewport;
        frame.ime_events.clear();
        frame.ime_seq = 0;
        frame.ime_cancelled = false;
        frame.last_script_error = last_script_error;
        Ok(RendererToHost::Navigated {
            tab_id: frame.tab_id,
            frame_id: frame.frame_id,
            origin_id: frame.origin_id,
            document_epoch: frame.document_epoch,
            url: frame.url.clone(),
        })
    }

    fn watermark(&self, frame_id: u64) -> Result<RendererToHost, CoreEngineError> {
        let frame = self
            .frames
            .get(&frame_id)
            .ok_or(CoreEngineError::UnknownFrame(frame_id))?;
        Ok(RendererToHost::Watermark {
            frame_id: frame.frame_id,
            document_epoch: frame.document_epoch,
            mutation_seq: frame.mutation_seq,
            cursor: frame.cursor,
        })
    }

    fn observe(
        &self,
        frame_id: u64,
        since_cursor: Option<u64>,
        max_nodes: u32,
    ) -> Result<RendererToHost, CoreEngineError> {
        let frame = self
            .frames
            .get(&frame_id)
            .ok_or(CoreEngineError::UnknownFrame(frame_id))?;
        if since_cursor == Some(frame.cursor) {
            return Ok(RendererToHost::Observation(WireObservation::Unchanged {
                frame_id: frame.frame_id,
                cursor: frame.cursor,
                mutation_seq: frame.mutation_seq,
            }));
        }
        let patch = project_snapshot_with_layout(
            &frame.dom,
            &frame.layout,
            &frame.styles,
            frame.frame_id,
            frame.origin_id,
            frame.document_epoch,
            frame.cursor,
            frame.mutation_seq,
            max_nodes,
        );
        Ok(RendererToHost::Observation(WireObservation::Patch(patch)))
    }

    fn find(
        &self,
        frame_id: u64,
        query: &str,
        limit: u32,
    ) -> Result<RendererToHost, CoreEngineError> {
        let frame = self
            .frames
            .get(&frame_id)
            .ok_or(CoreEngineError::UnknownFrame(frame_id))?;
        let matches = find_wire_refs_with_layout(
            &frame.dom,
            &frame.styles,
            frame.frame_id,
            frame.origin_id,
            frame.document_epoch,
            query,
            limit,
        );
        Ok(RendererToHost::FindResult { frame_id, matches })
    }

    #[allow(clippy::too_many_arguments)]
    async fn act(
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
            WireActionOp::Activate => self.apply_activate(frame_id, slot_index, &frame_url).await,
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

        frame.dom.set_value(slot_index, text.clone());
        record_ime_sequence(frame, &text);
        frame.mutation_seq = frame.mutation_seq.saturating_add(1);
        frame.cursor = frame.cursor.saturating_add(1);
        Ok(RendererToHost::ActionOutcome {
            applied: true,
            mutation_seq: frame.mutation_seq,
            detail: Some("input applied with IME sequence".to_owned()),
        })
    }

    async fn apply_activate(
        &mut self,
        frame_id: u64,
        slot_index: u32,
        frame_url: &str,
    ) -> Result<RendererToHost, CoreEngineError> {
        let pending_post = {
            let frame = self
                .frames
                .get(&frame_id)
                .ok_or(CoreEngineError::UnknownFrame(frame_id))?;
            check_activation_hit_test(frame, slot_index)?;
            build_activation_post(frame, slot_index, frame_url)?
        };

        let frame = self
            .frames
            .get_mut(&frame_id)
            .ok_or(CoreEngineError::UnknownFrame(frame_id))?;
        frame.mutation_seq = frame.mutation_seq.saturating_add(1);
        frame.cursor = frame.cursor.saturating_add(1);
        if let Some((target_url, payload)) = pending_post {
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

    fn capture(
        &self,
        frame_id: u64,
        max_width: u32,
        max_height: u32,
    ) -> Result<RendererToHost, CoreEngineError> {
        let frame = self
            .frames
            .get(&frame_id)
            .ok_or(CoreEngineError::UnknownFrame(frame_id))?;
        let (width, height, rgba) = frame.layout.render_rgba(max_width, max_height);
        Ok(RendererToHost::CaptureFrame {
            width,
            height,
            rgba,
        })
    }
}

fn build_document_state(html: &str) -> (SlabDom, Viewport, StyleMap, LayoutTree, Option<String>) {
    let mut dom = parse_html_chunked(html);
    let mut viewport = Viewport::default();
    let (outcome, err) = execute_document_scripts_with_partial(&mut dom, JsLimits::default());
    if let Some((x, y)) = outcome.scroll_to {
        viewport.scroll_x = x.max(0.0);
        viewport.scroll_y = y.max(0.0);
    }
    let last_script_error = err.map(|e| e.to_string());
    let styles = compute_styles(&dom);
    let layout = compute_layout(&dom, &styles, viewport);
    (dom, viewport, styles, layout, last_script_error)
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

fn record_ime_sequence(frame: &mut FrameState, text: &str) {
    let steps = [
        ("compositionstart", ""),
        ("compositionupdate", text),
        ("compositionend", text),
        ("beforeinput", text),
        ("input", text),
    ];
    for (event_type, data) in steps {
        frame.ime_seq = frame.ime_seq.saturating_add(1);
        frame.ime_events.push(ImeTraceEvent {
            event_type: event_type.to_owned(),
            data: data.to_owned(),
            seq: frame.ime_seq,
        });
    }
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

fn error_to_reply(err: CoreEngineError) -> RendererToHost {
    let code = match err {
        CoreEngineError::StaleControlGeneration { .. } => 1,
        CoreEngineError::UnknownFrame(_) => 2,
        CoreEngineError::ActionRejected(_) => 3,
        _ => 4,
    };
    RendererToHost::Error {
        code,
        message: err.to_string(),
    }
}

fn map_ipc(err: IpcError) -> CoreEngineError {
    CoreEngineError::Ipc(err.to_string())
}
