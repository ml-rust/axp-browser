//! `CoreRenderer` observation, query, watermark, capture, and subresource-chunk methods.

use axp_browser_ipc::{RendererToHost, WireObservation};

use super::frame_state::primary_document_font_style;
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

    pub(super) fn observe(
        &mut self,
        frame_id: u64,
        since_cursor: Option<u64>,
        max_nodes: u32,
    ) -> Result<RendererToHost, CoreEngineError> {
        let frame = self
            .frames
            .get_mut(&frame_id)
            .ok_or(CoreEngineError::UnknownFrame(frame_id))?;
        if since_cursor == Some(frame.cursor) {
            return Ok(RendererToHost::Observation(WireObservation::Unchanged {
                frame_id: frame.frame_id,
                cursor: frame.cursor,
                mutation_seq: frame.mutation_seq,
            }));
        }
        frame.ensure_layout_fresh();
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
        let frame = self
            .frames
            .get_mut(&frame_id)
            .ok_or(CoreEngineError::UnknownFrame(frame_id))?;
        frame.ensure_layout_fresh();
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
        if let Some(frame) = self.frames.get_mut(&frame_id) {
            frame.ensure_layout_fresh();
        }
        let frame = self
            .frames
            .get(&frame_id)
            .ok_or(CoreEngineError::UnknownFrame(frame_id))?;
        let doc_font_style = primary_document_font_style(&frame.dom);
        let paint_ctx = PaintContext {
            font_bytes: self.active_font_for_style(
                doc_font_style.family.as_deref(),
                doc_font_style.weight,
                doc_font_style.italic,
            ),
            images: Some(&self.image_cache),
            video_frames: Some(&frame.video_frames),
            canvas_frames: Some(&frame.canvas_frames),
        };
        super::iframe_paint::capture_frame_with_iframes(
            frame,
            max_width,
            max_height,
            &paint_ctx,
            |fam, weight, italic| {
                self.active_font_for_style(fam.or(doc_font_style.family.as_deref()), weight, italic)
            },
        )
    }

    pub(super) fn handle_subresource_chunk(
        &mut self,
        stream_id: u64,
        seq: u32,
        bytes: Vec<u8>,
        eof: bool,
    ) -> RendererToHost {
        let mut reply = self.subresources.append_chunk(stream_id, seq, bytes, eof);
        if eof && let Some(completed) = self.subresources.take_completed(stream_id) {
            let fid_opt =
                super::frame_state::target_frame_id(&completed.headers, self.last_active_frame_id);
            let (writes, child_writes) = self.ingest_completed_subresource(completed);
            let xproc = fid_opt
                .and_then(|fid| self.frames.get_mut(&fid))
                .map(|f| std::mem::take(&mut f.pending_cross_process_messages))
                .unwrap_or_default();
            if let RendererToHost::SubresourceAck {
                ref mut local_storage_writes,
                ref mut child_storage_writes,
                ref mut outbound_cross_process_messages,
                ..
            } = reply
            {
                *local_storage_writes = writes;
                *child_storage_writes = child_writes;
                *outbound_cross_process_messages = xproc;
            }
        }
        reply
    }
}
