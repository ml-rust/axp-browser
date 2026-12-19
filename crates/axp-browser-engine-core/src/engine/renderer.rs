//! `CoreRenderer` frame management, script evaluation, observation, and capture.

use std::collections::HashMap;

use axp_browser_ipc::{RendererToHost, WireObservation};

use crate::css::{StyleMap, compute_styles};
use crate::dom::SlabDom;
use crate::error::CoreEngineError;
use crate::js::{JsLimits, JsRunOutcome, eval_script_on_dom_with_partial};
use crate::layout::{LayoutTree, compute_layout};
use crate::project::{find_wire_refs_with_layout, project_snapshot_with_layout};
use crate::subresource::SubresourceBuffer;

use super::frame_state::{FrameState, ImeTraceEvent, build_document_state, record_ime_cancel};

/// Core HTML5/DOM renderer serving host commands over `FramedTransport`.
pub struct CoreRenderer {
    pub(super) frames: HashMap<u64, FrameState>,
    next_frame_id: u64,
    next_origin_id: u64,
    pub(super) live_control_generation: u64,
    pub(super) subresources: SubresourceBuffer,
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

    /// Return whether the most recent IME composition on `frame_id` was cancelled.
    #[must_use]
    pub fn ime_cancelled(&self, frame_id: u64) -> Option<bool> {
        self.frames.get(&frame_id).map(|f| f.ime_cancelled)
    }

    /// Record a cancelled IME composition on `frame_id`.
    pub fn cancel_ime(&mut self, frame_id: u64) -> Result<(), CoreEngineError> {
        let frame = self
            .frames
            .get_mut(&frame_id)
            .ok_or(CoreEngineError::UnknownFrame(frame_id))?;
        record_ime_cancel(frame);
        Ok(())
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
        let (outcome, err) = eval_script_on_dom_with_partial(
            &mut frame.dom,
            source,
            Some(frame.url.as_str()),
            JsLimits::default(),
        );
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

    pub(super) fn open_url(
        &mut self,
        tab_id: u64,
        url: &str,
        html: Option<&str>,
    ) -> Result<RendererToHost, CoreEngineError> {
        let html = html.ok_or_else(|| CoreEngineError::InvalidUrl {
            url: url.to_owned(),
            reason: "renderer requires pre-fetched HTML from host".to_owned(),
        })?;
        let (dom, viewport, styles, layout, last_script_error) = build_document_state(url, html);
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

    pub(super) fn navigate(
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
        let (dom, viewport, styles, layout, last_script_error) = build_document_state(url, html);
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

    pub(super) fn observe(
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

    pub(super) fn find(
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

    pub(super) fn capture(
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
