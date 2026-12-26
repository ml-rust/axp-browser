//! Multi-round subresource draining and streaming push helpers for [`SocketPairAdapter`].

use std::collections::HashSet;
use std::sync::atomic::Ordering;

use axp_browser_ipc::{WireSubresourceHint, WireSubresourceKind};

use super::adapter::SocketPairAdapter;
use super::bench::MAX_SUBRESOURCE_ROUNDS;
use super::net_bridge::{
    FetchedSubresource, build_subresource_headers, failed_fetch_subresource,
    fetch_page_subresources_streaming,
};
use crate::error::HostError;

impl SocketPairAdapter {
    pub(super) async fn finish_nav_subresources(
        &self,
        frame_id: u64,
        subresources: Vec<WireSubresourceHint>,
    ) {
        let (fetches, non_fetches): (Vec<_>, Vec<_>) = subresources
            .into_iter()
            .partition(|h| h.kind == WireSubresourceKind::Fetch);
        if !non_fetches.is_empty() {
            let _ = self
                .fetch_and_push_subresources_batch(frame_id, non_fetches)
                .await;
        }
        if !fetches.is_empty() {
            let done_notify = self.spawn_background_fetches(frame_id, fetches).await;
            let _ =
                tokio::time::timeout(std::time::Duration::from_millis(50), done_notify.notified())
                    .await;
        }
    }

    async fn record_and_prepare_document_headers(
        &self,
        frame_id: u64,
        base_url: &str,
        item: &FetchedSubresource,
        headers: &mut Vec<(String, String)>,
    ) -> bool {
        if item.kind != WireSubresourceKind::Document || !(200..300).contains(&item.status) {
            return false;
        }
        if item.sandboxed {
            self.record_committed_opaque_origin(frame_id).await;
            return false;
        }
        let effective = item
            .final_url
            .as_deref()
            .filter(|u| !u.is_empty())
            .map(str::to_owned)
            .or_else(|| super::net_bridge::resolve_subresource_url(base_url, &item.raw_url));
        let Some(child_url) = effective else {
            return false;
        };
        self.record_committed_frame_origin(frame_id, &child_url)
            .await;
        if let Some(bridge) = self.oopif_bridge.as_ref() {
            bridge.register_parent_adapter(frame_id, self.clone()).await;
            let tab_id = self.frame_tab_id(frame_id).await;
            let html = std::str::from_utf8(&item.body).unwrap_or("");
            let iframe_slot = item.iframe_slot.unwrap_or(0);
            match Box::pin(bridge.route_and_commit_child_with_placeholder(
                tab_id,
                frame_id,
                iframe_slot,
                item.iframe_size,
                base_url,
                &item.raw_url,
                &child_url,
                html,
                item,
            ))
            .await
            {
                Ok(Some(_binding)) => {
                    return true;
                }
                Ok(None) => {}
                Err(_) => {
                    let sid = self.next_stream_id.fetch_add(1, Ordering::Relaxed);
                    let mut h = build_subresource_headers(item, frame_id);
                    h.push(("content-type".to_owned(), "text/html".to_owned()));
                    h.push(("x-axp-replace-crashed".to_owned(), "1".to_owned()));
                    let body = crate::oopif_bridge::CRASHED_SITE_ERROR_HTML.as_bytes();
                    let _ = self.push_subresource_with_headers(sid, 200, h, body).await;
                    return true;
                }
            }
        }
        let child_seed = self.load_child_local_storage_seed(base_url, &child_url);
        if !child_seed.is_empty()
            && let Ok(encoded) = serde_json::to_string(&child_seed)
            && encoded.len() <= 32 * 1024
        {
            headers.push(("x-axp-child-storage".to_owned(), encoded));
        }
        false
    }

    pub(super) async fn push_fetched_subresource(
        &self,
        frame_id: u64,
        base_url: &str,
        item: &FetchedSubresource,
    ) -> bool {
        let stream_id = self.next_stream_id.fetch_add(1, Ordering::Relaxed);
        let mut headers = build_subresource_headers(item, frame_id);
        if self
            .record_and_prepare_document_headers(frame_id, base_url, item, &mut headers)
            .await
        {
            return true;
        }
        if let Some(lines) = self.cookie_snapshot_lines(base_url) {
            headers.push(("x-axp-cookie-sync".to_owned(), "1".to_owned()));
            for line in lines {
                headers.push(("x-axp-cookie".to_owned(), line));
            }
        }
        match self
            .push_subresource_with_headers(stream_id, item.status, headers, &item.body)
            .await
        {
            Ok((writes, child_writes, idb_ops)) => {
                self.persist_local_storage_writes(base_url, writes);
                self.persist_idb_ops(base_url, &idb_ops);
                if !child_writes.is_empty() {
                    let committed = self.frame_committed_origins(frame_id).await;
                    let _ =
                        self.persist_child_local_storage_writes(base_url, &committed, child_writes);
                }
                true
            }
            Err(_) => {
                self.subresource_errors.fetch_add(1, Ordering::Relaxed);
                if item.request_id.is_some() && item.status != 0 {
                    let fallback = failed_fetch_subresource(
                        item.request_id,
                        item.raw_url.clone(),
                        item.method.clone().unwrap_or_else(|| "GET".to_owned()),
                        item.body_hash.clone(),
                        item.credentials.unwrap_or_default(),
                        false,
                    );
                    let fb_stream = self.next_stream_id.fetch_add(1, Ordering::Relaxed);
                    let fb_headers = build_subresource_headers(&fallback, frame_id);
                    let _ = self
                        .push_subresource_with_headers(fb_stream, 0, fb_headers, &[])
                        .await;
                }
                false
            }
        }
    }

    pub(super) async fn push_failed_fetch_hints(
        &self,
        frame_id: u64,
        hints: &[WireSubresourceHint],
    ) {
        for hint in hints {
            if hint.kind != WireSubresourceKind::Fetch || hint.request_id.is_none() {
                continue;
            }
            let item = failed_fetch_subresource(
                hint.request_id,
                hint.raw_url.clone(),
                hint.method
                    .as_deref()
                    .map(str::to_ascii_uppercase)
                    .unwrap_or_else(|| "GET".to_owned()),
                None,
                hint.credentials,
                false,
            );
            let stream_id = self.next_stream_id.fetch_add(1, Ordering::Relaxed);
            let headers = build_subresource_headers(&item, frame_id);
            let _ = self
                .push_subresource_with_headers(stream_id, 0, headers, &[])
                .await;
        }
    }

    /// Fetch and push a single batch of subresources for `frame_id` without ticking the event loop,
    /// streaming each completed subresource to the renderer immediately as it finishes.
    pub async fn fetch_and_push_subresources_batch(
        &self,
        frame_id: u64,
        hints: Vec<WireSubresourceHint>,
    ) -> Result<u64, HostError> {
        if hints.is_empty() {
            return Ok(0);
        }
        let base_url = self.frame_url(frame_id).await.unwrap_or_default();
        let Ok(client) = self.net_client.clone() else {
            self.push_failed_fetch_hints(frame_id, &hints).await;
            return Ok(0);
        };
        let max_bytes = self.max_subresource_bytes();
        let committed_origins = self.frame_committed_origins(frame_id).await;
        let fetch_https = self.fetch_https;
        let profile_id = self.profile_id.clone();
        let base_for_task = base_url.clone();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let fetch_task = tokio::spawn(async move {
            fetch_page_subresources_streaming(
                &client,
                &base_for_task,
                &committed_origins,
                hints,
                fetch_https,
                &profile_id,
                max_bytes,
                tx,
            )
            .await
        });
        let mut completed: Vec<(usize, FetchedSubresource)> = Vec::new();
        while let Some((idx, item)) = rx.recv().await {
            completed.push((idx, item));
        }
        completed.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.raw_url.cmp(&b.1.raw_url)));
        let mut total_pushed = 0u64;
        for (_, item) in completed {
            if self
                .push_fetched_subresource(frame_id, &base_url, &item)
                .await
            {
                total_pushed = total_pushed.saturating_add(1);
            }
        }
        if let Ok(fetch_failures) = fetch_task.await {
            self.subresource_errors
                .fetch_add(fetch_failures, Ordering::Relaxed);
        }
        Ok(total_pushed)
    }

    /// Repeatedly fetch and push subresources up to [`MAX_SUBRESOURCE_ROUNDS`] rounds,
    /// returning `(pushed_count, optional_script_navigation, remaining_hints)` so callers
    /// never lose queued hints when a page chains more than 32 rounds.
    pub async fn drain_subresources_step(
        &self,
        frame_id: u64,
        initial_hints: Vec<WireSubresourceHint>,
    ) -> Result<(u64, Option<(String, bool)>, Vec<WireSubresourceHint>), HostError> {
        let base_url = self.frame_url(frame_id).await.unwrap_or_default();
        let mut seen: HashSet<(String, String)> = HashSet::new();
        let mut queue = initial_hints;
        let mut total_pushed = 0u64;
        let mut pending_nav: Option<(String, bool)> = None;

        for _ in 0..MAX_SUBRESOURCE_ROUNDS {
            if queue.is_empty() {
                let tick = self.tick_frame(frame_id, 0).await?;
                if let Some(url) = tick.navigate_url {
                    pending_nav = Some((url, tick.navigate_replace));
                    break;
                }
                queue = tick.pending_subresources;
            }
            let max_hints = self.max_subresource_hints();
            let mut batch = Vec::new();
            let mut remaining = Vec::new();
            for hint in queue.drain(..) {
                if batch.len() >= max_hints {
                    remaining.push(hint);
                    continue;
                }
                let is_uncached_kind = matches!(
                    hint.kind,
                    WireSubresourceKind::Document
                        | WireSubresourceKind::Fetch
                        | WireSubresourceKind::Script
                );
                let method = hint.method.as_deref().unwrap_or("GET").to_ascii_uppercase();
                let resolved = super::net_bridge::resolve_subresource_url(&base_url, &hint.raw_url)
                    .unwrap_or_else(|| hint.raw_url.clone());
                if is_uncached_kind || seen.insert((method, resolved)) {
                    batch.push(hint);
                }
            }
            queue = remaining;
            if batch.is_empty() {
                break;
            }
            let (fetches, non_fetches): (Vec<_>, Vec<_>) = batch
                .into_iter()
                .partition(|h| h.kind == WireSubresourceKind::Fetch);
            if !non_fetches.is_empty() {
                let pushed = self
                    .fetch_and_push_subresources_batch(frame_id, non_fetches)
                    .await?;
                total_pushed = total_pushed.saturating_add(pushed);
            }
            if !fetches.is_empty() {
                let done_notify = self.spawn_background_fetches(frame_id, fetches).await;
                let _ = tokio::time::timeout(
                    std::time::Duration::from_millis(50),
                    done_notify.notified(),
                )
                .await;
            }
            let tick = self.tick_frame(frame_id, 0).await?;
            if !tick.cancelled_fetch_ids.is_empty() {
                self.cancel_fetches_sync(frame_id, &tick.cancelled_fetch_ids);
            }
            if let Some(url) = tick.navigate_url {
                pending_nav = Some((url, tick.navigate_replace));
                break;
            }
            queue.extend(tick.pending_subresources);
            if queue.is_empty() {
                break;
            }
        }
        Ok((total_pushed, pending_nav, queue))
    }

    /// Repeatedly fetch and push subresources until no new `pending_subresources`
    /// are discovered or the safety round cap is reached.
    pub async fn drain_subresources_or_nav(
        &self,
        frame_id: u64,
        initial_hints: Vec<WireSubresourceHint>,
    ) -> Result<(u64, Option<(String, bool)>), HostError> {
        const MAX_DRAIN_CONTINUATIONS: usize = 16;
        let mut total_pushed = 0u64;
        let mut queue = initial_hints;
        for _ in 0..MAX_DRAIN_CONTINUATIONS {
            let (pushed, nav, remaining) = self.drain_subresources_step(frame_id, queue).await?;
            total_pushed = total_pushed.saturating_add(pushed);
            if nav.is_some() || remaining.is_empty() {
                return Ok((total_pushed, nav));
            }
            queue = remaining;
        }
        Ok((total_pushed, None))
    }

    /// Repeatedly fetch and push subresources until no new `pending_subresources`
    /// are discovered or [`MAX_SUBRESOURCE_ROUNDS`] rounds complete.
    ///
    /// Returns the total number of subresources fetched and pushed across all rounds.
    pub async fn drain_subresources(
        &self,
        frame_id: u64,
        initial_hints: Vec<WireSubresourceHint>,
    ) -> Result<u64, HostError> {
        let (pushed, _) = self
            .drain_subresources_or_nav(frame_id, initial_hints)
            .await?;
        Ok(pushed)
    }
}
