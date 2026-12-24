//! Out-of-process iframe helpers for [`SocketPairAdapter`].

use std::sync::atomic::Ordering;

use axp_browser_ipc::{
    HostToRenderer, RendererToHost, WireCrossProcessMessage, WireInputEvent, WireOopifRect,
};

use super::adapter::SocketPairAdapter;
use super::wire_codec::{expect_navigated, unexpected_or_error};
use crate::adapter::{CaptureResult, InputResult, NavigatedState};
use crate::error::HostError;
use crate::oopif_bridge::{CRASHED_SITE_ERROR_HTML, crashed_doc_headers};

impl SocketPairAdapter {
    /// Commit `html` for a cross-site child `<iframe>` in a dedicated site process
    /// with exact viewport, referrer, and frame-tree context from its first script.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn open_url_with_html_direct(
        &self,
        tab_id: u64,
        child_frame_id: u64,
        parent_frame_id: u64,
        top_frame_id: u64,
        parent_length: u32,
        viewport_size: (u32, u32),
        referrer: &str,
        url: &str,
        html: &str,
    ) -> Result<(NavigatedState, Vec<WireCrossProcessMessage>), HostError> {
        let local_storage_seed = self.load_local_storage_seed(url);
        let reply = self
            .call(HostToRenderer::OpenChildFrame {
                tab_id,
                child_frame_id,
                parent_frame_id,
                top_frame_id,
                parent_length,
                viewport_width: viewport_size.0.max(1),
                viewport_height: viewport_size.1.max(1),
                referrer: referrer.to_owned(),
                url: url.to_owned(),
                html: html.to_owned(),
                local_storage_seed,
            })
            .await?;
        let outbound = match &reply {
            RendererToHost::Navigated {
                outbound_cross_process_messages,
                ..
            } => outbound_cross_process_messages.clone(),
            _ => Vec::new(),
        };
        let navigated = expect_navigated(reply)?;
        self.record_frame_nav(&navigated.state).await;
        Ok((navigated.state, outbound))
    }

    /// Deliver a host-routed [`WireCrossProcessMessage`] into `frame_id`.
    pub(crate) async fn deliver_cross_process_message(
        &self,
        frame_id: u64,
        message: WireCrossProcessMessage,
    ) -> Result<(), HostError> {
        let _ = self
            .call(HostToRenderer::DeliverCrossProcessMessage { frame_id, message })
            .await?;
        Ok(())
    }

    /// Query layout-resolved rectangles for remote OOPIF child iframes in `frame_id`.
    pub(crate) async fn query_oopif_rects(
        &self,
        frame_id: u64,
    ) -> Result<Vec<WireOopifRect>, HostError> {
        match self
            .call(HostToRenderer::QueryOopifRects { frame_id })
            .await?
        {
            RendererToHost::OopifRects { rects, .. } => Ok(rects),
            other => Err(unexpected_or_error(other, "OopifRects")),
        }
    }

    /// Capture a frame directly from its own renderer process without recursing into OOPIF children.
    pub(crate) async fn capture_single_process(
        &self,
        frame_id: u64,
        max_width: u32,
        max_height: u32,
    ) -> Result<CaptureResult, HostError> {
        match self
            .call(HostToRenderer::Capture {
                frame_id,
                max_width,
                max_height,
            })
            .await?
        {
            RendererToHost::CaptureFrame {
                width,
                height,
                rgba,
                sensitive_rects,
                ..
            } => Ok(CaptureResult {
                width,
                height,
                rgba,
                sensitive_rects,
            }),
            other => Err(unexpected_or_error(other, "CaptureFrame")),
        }
    }

    /// Send an input event directly to a frame's own renderer process without OOPIF hit-testing.
    pub(crate) async fn send_input_single_process(
        &self,
        frame_id: u64,
        event: WireInputEvent,
    ) -> Result<InputResult, HostError> {
        match self
            .call(HostToRenderer::InputEvent { frame_id, event })
            .await?
        {
            RendererToHost::InputOutcome(outcome) => Ok(InputResult {
                applied: outcome.applied,
                navigate_url: outcome.navigate_url,
                navigate_replace: outcome.navigate_replace,
                mutation_seq: outcome.mutation_seq,
                cursor: outcome.cursor,
            }),
            other => Err(unexpected_or_error(other, "InputOutcome")),
        }
    }

    pub(super) async fn frame_tab_id(&self, frame_id: u64) -> u64 {
        self.state
            .lock()
            .await
            .frames
            .get(&frame_id)
            .map_or(1, |m| m.tab_id)
    }

    pub(super) async fn reap_crashed_oopif_children(&self, parent_frame_id: u64) {
        let Some(bridge) = self.oopif_bridge.as_ref() else {
            return;
        };
        for slot in bridge.reap_crashed_children(parent_frame_id).await {
            let sid = self.next_stream_id.fetch_add(1, Ordering::Relaxed);
            let hdrs = crashed_doc_headers(&slot);
            let body = CRASHED_SITE_ERROR_HTML.as_bytes();
            let _ = self
                .push_subresource_with_headers(sid, 200, hdrs, body)
                .await;
        }
    }
}

/// Blit a child RGBA8 image onto a parent RGBA8 buffer at `(dst_x, dst_y)`, clipping cleanly.
#[allow(clippy::too_many_arguments)]
pub(super) fn blit_rgba_rect(
    parent_rgba: &mut [u8],
    parent_w: u32,
    parent_h: u32,
    dst_x: u32,
    dst_y: u32,
    child_rgba: &[u8],
    child_w: u32,
    child_h: u32,
) {
    let max_rows = child_h.min(parent_h.saturating_sub(dst_y));
    let max_cols = child_w.min(parent_w.saturating_sub(dst_x));
    let row_bytes = (max_cols as usize).saturating_mul(4);
    if row_bytes == 0 || max_rows == 0 {
        return;
    }
    for row in 0..max_rows {
        let src_off = (row as usize)
            .saturating_mul(child_w as usize)
            .saturating_mul(4);
        let dst_off = ((dst_y.saturating_add(row) as usize)
            .saturating_mul(parent_w as usize)
            .saturating_add(dst_x as usize))
        .saturating_mul(4);
        let Some(src_end) = src_off.checked_add(row_bytes) else {
            break;
        };
        let Some(dst_end) = dst_off.checked_add(row_bytes) else {
            break;
        };
        if src_end <= child_rgba.len() && dst_end <= parent_rgba.len() {
            parent_rgba[dst_off..dst_end].copy_from_slice(&child_rgba[src_off..src_end]);
        }
    }
}
