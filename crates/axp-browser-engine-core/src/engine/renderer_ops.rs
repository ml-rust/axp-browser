//! `CoreRenderer` observation, query, watermark, capture, and subresource-chunk methods.

use axp_browser_ipc::{RendererToHost, WireObservation};

use super::frame_state::{FrameState, primary_document_font_style};
use super::renderer::CoreRenderer;
use crate::error::CoreEngineError;
use crate::project::find_wire_refs_with_layout;
use crate::raster::PaintContext;

impl CoreRenderer {
    pub(super) fn watermark(&self, frame_id: u64) -> Result<RendererToHost, CoreEngineError> {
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

    pub(super) fn wait_settled(
        &self,
        frame_id: u64,
        _quiet_window_ms: u64,
        _max_wait_ms: u64,
    ) -> Result<RendererToHost, CoreEngineError> {
        let frame = self
            .frames
            .get(&frame_id)
            .ok_or(CoreEngineError::UnknownFrame(frame_id))?;
        Ok(RendererToHost::Settled {
            frame_id: frame.frame_id,
            document_epoch: frame.document_epoch,
            mutation_seq: frame.mutation_seq,
            cursor: frame.cursor,
            settled: frame.pending_fetch_urls.is_empty(),
        })
    }

    pub(super) fn compute_frame_layout_with_resources(
        &self,
        frame: &FrameState,
        styles: &crate::css::StyleMap,
    ) -> crate::layout::LayoutTree {
        let doc_font_style = primary_document_font_style(&frame.dom);
        let layout_resolve_font = |style: &crate::css::ComputedStyle, text: &str| {
            let effective_fam = style
                .font_family
                .as_deref()
                .or(doc_font_style.family.as_deref());
            if let Some(family_list) = effective_fam
                && let Some(bytes) = frame.font_faces.resolve_family_list_for_text(
                    family_list,
                    style.font_weight,
                    style.font_italic,
                    Some(text),
                )
            {
                return Some(bytes);
            }
            self.active_font_for_style(effective_fam, style.font_weight, style.font_italic)
        };
        crate::layout::compute_layout_with_resources(
            &frame.dom,
            styles,
            frame.viewport,
            (!self.image_cache.is_empty()).then_some(&self.image_cache),
            Some(&frame.url),
            Some(&layout_resolve_font),
        )
    }

    pub(super) fn refresh_frame_layout_with_resources(
        &mut self,
        frame_id: u64,
    ) -> Result<(), CoreEngineError> {
        let needs_layout = {
            let frame = self
                .frames
                .get_mut(&frame_id)
                .ok_or(CoreEngineError::UnknownFrame(frame_id))?;
            let dirty = frame.styles_dirty || frame.layout_dirty || frame.layout_partial;
            if frame.styles_dirty {
                let interaction = frame.interaction_state();
                frame.styles = crate::css::compute_styles_with_state(
                    &frame.dom,
                    &crate::css::MediaEnv::default(),
                    &frame.cosmetic_selectors,
                    &interaction,
                );
                frame.styles_dirty = false;
            }
            dirty
        };
        if needs_layout {
            let new_layout = {
                let frame = self
                    .frames
                    .get(&frame_id)
                    .ok_or(CoreEngineError::UnknownFrame(frame_id))?;
                self.compute_frame_layout_with_resources(frame, &frame.styles)
            };
            if let Some(frame) = self.frames.get_mut(&frame_id) {
                frame.layout = new_layout;
                frame.layout_dirty = false;
                frame.layout_partial = false;
            }
        }
        Ok(())
    }

    pub(super) fn observe(
        &mut self,
        frame_id: u64,
        since_cursor: Option<u64>,
        max_nodes: u32,
    ) -> Result<RendererToHost, CoreEngineError> {
        {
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
        }
        self.refresh_frame_layout_with_resources(frame_id)?;
        let frame = self
            .frames
            .get_mut(&frame_id)
            .ok_or(CoreEngineError::UnknownFrame(frame_id))?;
        let mut patch = crate::project::project_snapshot_with_layout_and_focus(
            &frame.dom,
            &frame.layout,
            &frame.styles,
            frame.frame_id,
            frame.origin_id,
            frame.document_epoch,
            frame.cursor,
            frame.mutation_seq,
            max_nodes,
            frame.focused_slot.map(|(idx, _)| idx),
        );
        super::iframe_paint::append_child_frame_observations(frame, &mut patch, max_nodes);
        Ok(RendererToHost::Observation(WireObservation::Patch(patch)))
    }

    pub(super) fn find(
        &mut self,
        frame_id: u64,
        query: &str,
        limit: u32,
    ) -> Result<RendererToHost, CoreEngineError> {
        self.refresh_frame_layout_with_resources(frame_id)?;
        let frame = self
            .frames
            .get_mut(&frame_id)
            .ok_or(CoreEngineError::UnknownFrame(frame_id))?;
        let mut matches = find_wire_refs_with_layout(
            &frame.dom,
            &frame.styles,
            frame.frame_id,
            frame.origin_id,
            frame.document_epoch,
            query,
            limit,
        );
        super::iframe_paint::append_child_frame_find_matches(frame, query, limit, &mut matches);
        Ok(RendererToHost::FindResult { frame_id, matches })
    }

    pub(super) fn capture(
        &mut self,
        frame_id: u64,
        max_width: u32,
        max_height: u32,
    ) -> Result<RendererToHost, CoreEngineError> {
        self.refresh_frame_layout_with_resources(frame_id)?;
        let frame = self
            .frames
            .get(&frame_id)
            .ok_or(CoreEngineError::UnknownFrame(frame_id))?;
        let doc_font_style = primary_document_font_style(&frame.dom);
        let resolve_font = |fam: Option<&str>, weight: u16, italic: bool, text: Option<&str>| {
            let effective_fam = fam.or(doc_font_style.family.as_deref());
            if let Some(family_list) = effective_fam
                && let Some(bytes) =
                    frame
                        .font_faces
                        .resolve_family_list_for_text(family_list, weight, italic, text)
            {
                return Some(bytes);
            }
            self.active_font_for_style(effective_fam, weight, italic)
        };
        let paint_ctx = PaintContext {
            font_bytes: resolve_font(None, doc_font_style.weight, doc_font_style.italic, None),
            images: Some(&self.image_cache),
            base_url: Some(frame.url.as_str()),
            video_frames: Some(&frame.video_frames),
            canvas_frames: Some(&frame.canvas_frames),
        };
        super::iframe_paint::capture_frame_with_iframes(
            frame,
            max_width,
            max_height,
            &paint_ctx,
            resolve_font,
        )
    }

    pub(super) fn handle_subresource_headers(
        &mut self,
        stream_id: u64,
        status: u16,
        headers: Vec<(String, String)>,
        total_len: Option<u64>,
    ) -> RendererToHost {
        let kind = super::frame_state::classify_subresource(&headers);
        let fid_opt = super::frame_state::target_frame_id(&headers, self.last_active_frame_id);
        let meta = super::frame_state::parse_fetch_subresource_meta(&headers);
        if kind == Some(super::frame_state::SubresourceKind::Fetch)
            && status != 0
            && status != 304
            && let Some(meta) = meta
            && !meta.timed_out
            && let Some(request_id) = meta.request_id
            && let Some(frame_id) = fid_opt
            && let Some(frame) = self.frames.get_mut(&frame_id)
            && let Some(actor) = frame.js_actor.as_mut()
        {
            let url = meta.url.clone();
            let clean_headers: Vec<(String, String)> = headers
                .iter()
                .filter(|(k, _)| !k.to_ascii_lowercase().starts_with("x-axp-"))
                .cloned()
                .collect();
            actor.begin_streaming_fetch(request_id, status, url, clean_headers);
            self.active_streaming_fetches
                .insert(stream_id, (frame_id, request_id));
        }
        self.subresources
            .record_headers(stream_id, status, headers, total_len)
    }

    pub(super) fn handle_realtime_event(
        &mut self,
        frame_id: u64,
        event: axp_browser_ipc::WireRealtimeEvent,
    ) -> Result<RendererToHost, CoreEngineError> {
        let frame = self
            .frames
            .get_mut(&frame_id)
            .ok_or(CoreEngineError::UnknownFrame(frame_id))?;
        const MAX_PENDING_REALTIME_EVENTS: usize = 1024;
        if frame.pending_realtime_events.len() < MAX_PENDING_REALTIME_EVENTS {
            frame.pending_realtime_events.push(event);
        }
        Ok(RendererToHost::ControlGenAck {
            control_generation: self.live_control_generation,
        })
    }

    pub(super) fn handle_subresource_chunk(
        &mut self,
        stream_id: u64,
        seq: u32,
        bytes: Vec<u8>,
        eof: bool,
    ) -> RendererToHost {
        let streaming = if eof {
            self.active_streaming_fetches.remove(&stream_id)
        } else {
            self.active_streaming_fetches.get(&stream_id).copied()
        };
        if let Some((frame_id, request_id)) = streaming
            && let Some(frame) = self.frames.get_mut(&frame_id)
            && let Some(actor) = frame.js_actor.as_mut()
        {
            actor.push_streaming_fetch_chunk(request_id, bytes.clone(), eof);
        }
        let mut reply = self.subresources.append_chunk(stream_id, seq, bytes, eof);
        if eof && let Some(completed) = self.subresources.take_completed(stream_id) {
            let fid_opt =
                super::frame_state::target_frame_id(&completed.headers, self.last_active_frame_id);
            let (writes, child_writes) = self.ingest_completed_subresource(completed);
            let (xproc, ops) = fid_opt
                .and_then(|fid| self.frames.get_mut(&fid))
                .map(|f| {
                    let x = std::mem::take(&mut f.pending_cross_process_messages);
                    let o = std::mem::take(&mut f.pending_idb_ops);
                    (x, o)
                })
                .unwrap_or_default();
            if let RendererToHost::SubresourceAck {
                local_storage_writes,
                child_storage_writes,
                outbound_cross_process_messages,
                idb_ops,
                ..
            } = &mut reply
            {
                *local_storage_writes = writes;
                *child_storage_writes = child_writes;
                *outbound_cross_process_messages = xproc;
                *idb_ops = ops;
            }
        }
        reply
    }
}
