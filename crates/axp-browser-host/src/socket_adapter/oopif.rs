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
        top_url: &str,
        url: &str,
        html: &str,
    ) -> Result<(NavigatedState, Vec<WireCrossProcessMessage>), HostError> {
        let local_storage_seed = self.load_child_frame_seed(top_url, url);
        let idb_seed = self.load_child_idb_seed(top_url, url);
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
                idb_seed,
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
        self.persist_child_frame_local_storage_writes(top_url, url, navigated.local_storage_writes);
        self.persist_child_idb_ops(top_url, url, &navigated.idb_ops);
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

    /// Fetch a single `Document` subresource hint using this adapter's origin/cookie/policy context.
    pub(crate) async fn fetch_document_hint(
        &self,
        frame_id: u64,
        hint: axp_browser_ipc::WireSubresourceHint,
    ) -> Option<(String, super::net_bridge::FetchedSubresource)> {
        let base_url = self.frame_url(frame_id).await.unwrap_or_default();
        let client = self.net_client.clone().ok()?;
        let committed_origins = self.frame_committed_origins(frame_id).await;
        let max_bytes = self.max_subresource_bytes();
        let fetch_https = self.fetch_https;
        let profile_id = self.profile_id.clone();
        let base_c = base_url.clone();
        let item = tokio::spawn(async move {
            super::net_bridge::fetch_single_hint(
                &client,
                &base_c,
                &committed_origins,
                hint,
                fetch_https,
                &profile_id,
                max_bytes,
            )
            .await
        })
        .await
        .ok()??;
        Some((base_url, item))
    }

    /// Push a same-site document directly into this renderer process without OOPIF routing,
    /// returning any outbound cross-process messages produced while running its scripts.
    pub(crate) async fn push_same_site_document_direct(
        &self,
        frame_id: u64,
        base_url: &str,
        item: &super::net_bridge::FetchedSubresource,
    ) -> Vec<WireCrossProcessMessage> {
        let stream_id = self.next_stream_id.fetch_add(1, Ordering::Relaxed);
        let mut headers = super::net_bridge::build_subresource_headers(item, frame_id);
        let effective = item
            .final_url
            .as_deref()
            .filter(|u| !u.is_empty())
            .map(str::to_owned)
            .or_else(|| super::net_bridge::resolve_subresource_url(base_url, &item.raw_url));
        if let Some(child_url) = effective {
            self.record_committed_frame_origin(frame_id, &child_url)
                .await;
            let child_seed = self.load_child_local_storage_seed(base_url, &child_url);
            if !child_seed.is_empty()
                && let Ok(encoded) = serde_json::to_string(&child_seed)
                && encoded.len() <= 32 * 1024
            {
                headers.push(("x-axp-child-storage".to_owned(), encoded));
            }
        }
        if let Some(lines) = self.cookie_snapshot_lines(base_url) {
            headers.push(("x-axp-cookie-sync".to_owned(), "1".to_owned()));
            for line in lines {
                headers.push(("x-axp-cookie".to_owned(), line));
            }
        }
        match self
            .push_subresource_with_headers_xproc(stream_id, item.status, headers, &item.body)
            .await
        {
            Ok((writes, child_writes, xproc, idb_ops)) => {
                self.persist_local_storage_writes(base_url, writes);
                self.persist_idb_ops(base_url, &idb_ops);
                if !child_writes.is_empty() {
                    let committed = self.frame_committed_origins(frame_id).await;
                    let _ =
                        self.persist_child_local_storage_writes(base_url, &committed, child_writes);
                }
                xproc
            }
            Err(_) => Vec::new(),
        }
    }

    async fn push_subresource_with_headers_xproc(
        &self,
        stream_id: u64,
        status: u16,
        headers: Vec<(String, String)>,
        bytes: &[u8],
    ) -> Result<
        (
            Vec<(String, Option<String>)>,
            Vec<(String, String, Option<String>)>,
            Vec<WireCrossProcessMessage>,
            Vec<axp_browser_ipc::WireIdbOp>,
        ),
        HostError,
    > {
        let reply = self
            .call(HostToRenderer::SubresourceHeaders {
                stream_id,
                status,
                headers,
                total_len: Some(bytes.len() as u64),
            })
            .await?;
        let (mut remaining_credits, mut writes, mut child_writes, mut idb_ops) =
            super::wire_codec::check_subresource_ack_with_idb(reply, stream_id)?;
        let mut xproc = Vec::new();
        let chunks: Vec<&[u8]> = if bytes.is_empty() {
            vec![&[]]
        } else {
            bytes
                .chunks(axp_browser_ipc::MAX_SUBRESOURCE_CHUNK_BYTES)
                .collect()
        };
        let last_idx = chunks.len().saturating_sub(1);
        for (idx, chunk) in chunks.into_iter().enumerate() {
            if remaining_credits == 0 {
                return Err(HostError::Ipc(
                    "renderer granted zero subresource credits".to_owned(),
                ));
            }
            remaining_credits -= 1;
            let seq = u32::try_from(idx)
                .map_err(|_| HostError::InvalidParams("subresource chunk index overflow".into()))?;
            let reply = self
                .call(HostToRenderer::SubresourceChunk {
                    stream_id,
                    seq,
                    bytes: chunk.to_vec(),
                    eof: idx == last_idx,
                })
                .await?;
            match reply {
                RendererToHost::SubresourceAck {
                    stream_id: ack_id,
                    credits,
                    local_storage_writes,
                    child_storage_writes,
                    outbound_cross_process_messages,
                    idb_ops: chunk_idb_ops,
                } if ack_id == stream_id => {
                    remaining_credits = remaining_credits.saturating_add(credits);
                    writes.extend(local_storage_writes);
                    child_writes.extend(child_storage_writes);
                    xproc.extend(outbound_cross_process_messages);
                    idb_ops.extend(chunk_idb_ops);
                }
                other => {
                    let _ = super::wire_codec::check_subresource_ack_with_idb(other, stream_id)?;
                }
            }
        }
        Ok((writes, child_writes, xproc, idb_ops))
    }

    /// Push only a lightweight OOPIF placeholder document for a cross-site iframe slot.
    pub(crate) async fn push_oopif_placeholder(
        &self,
        frame_id: u64,
        item: &super::net_bridge::FetchedSubresource,
        child_frame_id: u64,
        origin: &str,
        iframe_slot: u32,
    ) {
        let sid = self.next_stream_id.fetch_add(1, Ordering::Relaxed);
        let mut h = super::net_bridge::build_subresource_headers(item, frame_id);
        h.push(("content-type".to_owned(), "text/html".to_owned()));
        h.push((
            "x-axp-oopif-frame-id".to_owned(),
            child_frame_id.to_string(),
        ));
        h.push(("x-axp-oopif-origin".to_owned(), origin.to_owned()));
        h.push(("x-axp-oopif-slot".to_owned(), iframe_slot.to_string()));
        let placeholder = b"<!doctype html><body></body>";
        let _ = self
            .push_subresource_with_headers(sid, 200, h, placeholder)
            .await;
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
