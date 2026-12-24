//! Host-side benchmark-mode RPC helpers and multi-round subresource draining
//! for [`SocketPairAdapter`].

use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use axp_browser_ipc::{
    HostToRenderer, MAX_BENCH_SUBRESOURCE_HINTS, MAX_SUBRESOURCE_HINTS, RendererToHost,
    WireSubresourceHint, WireSubresourceKind,
};

use super::adapter::SocketPairAdapter;
use super::net_bridge::{
    FetchedSubresource, MAX_BENCH_SUBRESOURCE_BYTES, MAX_SUBRESOURCE_BYTES,
    build_subresource_headers, failed_fetch_subresource, fetch_page_subresources_streaming,
    fetch_single_hint, host_key_for_url,
};
use super::url_util::{TabFetchLimiter, acquire_fetch_permits};
use super::wire_codec::unexpected_or_error;
use crate::error::HostError;

/// Maximum multi-round subresource fetch iterations per [`SocketPairAdapter::drain_subresources`] call.
pub const MAX_SUBRESOURCE_ROUNDS: usize = 32;

/// Result returned by [`SocketPairAdapter::tick_frame`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TickFrameOutcome {
    /// Target frame identifier.
    pub frame_id: u64,
    /// Newly discovered subresources (dynamic scripts, module imports, fetches).
    pub pending_subresources: Vec<WireSubresourceHint>,
    /// Number of timers still queued after this tick.
    pub pending_timers: u32,
    /// Number of `requestAnimationFrame` callbacks still queued after this tick.
    pub pending_raf: u32,
    /// Renderer DOM/layout mutation sequence after this tick.
    pub mutation_seq: u64,
    /// Milliseconds until the next due timer (`Some(0)` if animation frames are queued, `None` when idle).
    pub next_due_ms: Option<u64>,
    /// Most recent JavaScript error recorded on the frame, if any.
    pub last_script_error: Option<String>,
    /// Optional script-initiated navigation URL (`http`/`https`) requested during this or an earlier turn.
    pub navigate_url: Option<String>,
    /// `true` when the script navigation came from `location.replace(...)`.
    pub navigate_replace: bool,
    /// Unique request IDs of in-flight fetches or XHRs aborted during this tick.
    pub cancelled_fetch_ids: Vec<u64>,
    /// Pending `document.cookie` writes `(document_url, raw_assignment)` recorded during this tick.
    pub cookie_writes: Vec<(String, String)>,
    /// Bounded child-origin `localStorage` write diffs `(origin, key, value)` from isolated agents.
    pub child_storage_writes: Vec<(String, String, Option<String>)>,
    /// Outbound cross-process messages emitted during this tick.
    pub outbound_cross_process_messages: Vec<axp_browser_ipc::WireCrossProcessMessage>,
}

/// Result returned by [`SocketPairAdapter::click_selector`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClickSelectorOutcome {
    /// `true` when a matching element was found and clicked.
    pub clicked: bool,
    /// Most recent JavaScript error recorded on the frame, if any.
    pub last_script_error: Option<String>,
    /// Optional script-initiated navigation URL (`http`/`https`) requested by the click handler.
    pub navigate_url: Option<String>,
    /// `true` when the script navigation came from `location.replace(...)`.
    pub navigate_replace: bool,
}

/// Result returned by [`SocketPairAdapter::query_selector_text`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuerySelectorTextOutcome {
    /// `true` when a matching element was found.
    pub found: bool,
    /// Trimmed `textContent` of the matched element when found.
    pub text: Option<String>,
}

impl SocketPairAdapter {
    /// Enable or disable opt-in benchmark mode on both host and renderer.
    ///
    /// Benchmark mode raises the per-subresource fetch cap to 8 MiB, allows up to
    /// 256 subresource hints per round, and configures `JsLimits::benchmark()`.
    pub async fn set_bench_mode(&self, enabled: bool) -> Result<bool, HostError> {
        let reply = self.call(HostToRenderer::SetBenchMode { enabled }).await?;
        match reply {
            RendererToHost::BenchModeAck { enabled: active } => {
                self.bench_mode.store(active, Ordering::Relaxed);
                Ok(active)
            }
            other => Err(unexpected_or_error(other, "BenchModeAck")),
        }
    }

    /// Return whether opt-in benchmark mode is currently enabled on this adapter.
    #[must_use]
    pub fn is_bench_mode(&self) -> bool {
        self.bench_mode.load(Ordering::Relaxed)
    }

    /// Return the active per-round subresource hint limit.
    pub(super) fn max_subresource_hints(&self) -> usize {
        if self.is_bench_mode() {
            MAX_BENCH_SUBRESOURCE_HINTS
        } else {
            MAX_SUBRESOURCE_HINTS
        }
    }

    /// Return the active per-subresource response byte limit.
    pub(super) fn max_subresource_bytes(&self) -> usize {
        if self.is_bench_mode() {
            MAX_BENCH_SUBRESOURCE_BYTES
        } else {
            MAX_SUBRESOURCE_BYTES
        }
    }

    /// Advance a frame's event loop, draining due timers and one `rAF` wave.
    pub async fn tick_frame(
        &self,
        frame_id: u64,
        advance_ms: u64,
    ) -> Result<TickFrameOutcome, HostError> {
        self.tick_frame_with_raf(frame_id, advance_ms, true).await
    }

    /// Advance a frame's event loop on its own renderer process without recursing into OOPIF children.
    pub(crate) async fn tick_frame_single_process(
        &self,
        frame_id: u64,
        advance_ms: u64,
        run_raf: bool,
    ) -> Result<TickFrameOutcome, HostError> {
        let reply = self
            .call(HostToRenderer::TickFrame {
                frame_id,
                advance_ms,
                run_raf,
            })
            .await?;
        match reply {
            RendererToHost::TickFrameResult {
                frame_id,
                pending_subresources,
                pending_timers,
                pending_raf,
                mutation_seq,
                next_due_ms,
                last_script_error,
                navigate_url,
                navigate_replace,
                cancelled_fetch_ids,
                cookie_writes,
                child_storage_writes,
                outbound_cross_process_messages,
            } => {
                self.apply_script_cookie_writes(&cookie_writes);
                if !child_storage_writes.is_empty() {
                    let base_url = self.frame_url(frame_id).await.unwrap_or_default();
                    let committed = self.frame_committed_origins(frame_id).await;
                    let _ = self.persist_child_local_storage_writes(
                        &base_url,
                        &committed,
                        child_storage_writes.clone(),
                    );
                }
                Ok(TickFrameOutcome {
                    frame_id,
                    pending_subresources,
                    pending_timers,
                    pending_raf,
                    mutation_seq,
                    next_due_ms,
                    last_script_error,
                    navigate_url,
                    navigate_replace,
                    cancelled_fetch_ids,
                    cookie_writes,
                    child_storage_writes,
                    outbound_cross_process_messages,
                })
            }
            other => Err(unexpected_or_error(other, "TickFrameResult")),
        }
    }

    /// Advance a frame's event loop, draining due timers and optionally one `rAF` wave when `run_raf` is `true`.
    pub async fn tick_frame_with_raf(
        &self,
        frame_id: u64,
        advance_ms: u64,
        run_raf: bool,
    ) -> Result<TickFrameOutcome, HostError> {
        self.reap_crashed_oopif_children(frame_id).await;
        let out = self
            .tick_frame_single_process(frame_id, advance_ms, run_raf)
            .await?;
        if let Some(bridge) = self.oopif_bridge.as_ref() {
            bridge.register_parent_adapter(frame_id, self.clone()).await;
            if !out.outbound_cross_process_messages.is_empty() {
                bridge
                    .route_cross_process_messages(
                        frame_id,
                        out.outbound_cross_process_messages.clone(),
                    )
                    .await;
            }
            bridge
                .tick_children_and_route(frame_id, advance_ms, run_raf)
                .await;
        }
        Ok(out)
    }

    /// Click the first element matching CSS `selector` in `frame_id`.
    pub async fn click_selector(
        &self,
        frame_id: u64,
        selector: &str,
    ) -> Result<ClickSelectorOutcome, HostError> {
        let reply = self
            .call(HostToRenderer::ClickSelector {
                frame_id,
                selector: selector.to_owned(),
            })
            .await?;
        match reply {
            RendererToHost::ClickSelectorResult {
                clicked,
                last_script_error,
                navigate_url,
                navigate_replace,
            } => Ok(ClickSelectorOutcome {
                clicked,
                last_script_error,
                navigate_url,
                navigate_replace,
            }),
            other => Err(unexpected_or_error(other, "ClickSelectorResult")),
        }
    }

    /// Query the trimmed `textContent` of the first element matching CSS `selector`.
    pub async fn query_selector_text(
        &self,
        frame_id: u64,
        selector: &str,
    ) -> Result<QuerySelectorTextOutcome, HostError> {
        let reply = self
            .call(HostToRenderer::QuerySelectorText {
                frame_id,
                selector: selector.to_owned(),
            })
            .await?;
        match reply {
            RendererToHost::QuerySelectorTextResult { found, text } => {
                Ok(QuerySelectorTextOutcome { found, text })
            }
            other => Err(unexpected_or_error(other, "QuerySelectorTextResult")),
        }
    }

    /// Open `url` with pre-supplied `html` directly in the renderer (bypassing the initial fetch).
    pub async fn open_url_with_html(
        &self,
        tab_id: u64,
        url: &str,
        html: &str,
    ) -> Result<crate::adapter::NavigatedState, HostError> {
        let local_storage_seed = self.load_local_storage_seed(url);
        let reply = self
            .call(HostToRenderer::OpenUrl {
                tab_id,
                url: url.to_owned(),
                html: Some(html.to_owned()),
                local_storage_seed,
            })
            .await?;
        self.finish_navigation(reply).await
    }

    pub(super) async fn navigate_cancellable_impl(
        &self,
        tab_id: u64,
        frame_id: u64,
        url: &str,
        mut cancel: tokio::sync::watch::Receiver<bool>,
    ) -> Result<Option<crate::adapter::NavigatedState>, HostError> {
        if *cancel.borrow() {
            return Ok(None);
        }
        let (effective_url, html) = tokio::select! {
            biased;
            () = async {
                while !*cancel.borrow() {
                    if cancel.changed().await.is_err() {
                        std::future::pending::<()>().await;
                    }
                }
            } => return Ok(None),
            res = self.fetch_html_for_url(url) => res?,
        };
        if *cancel.borrow() {
            return Ok(None);
        }
        let local_storage_seed = self.load_local_storage_seed(&effective_url);
        let reply = self
            .call(HostToRenderer::Navigate {
                tab_id,
                frame_id,
                url: effective_url,
                html,
                local_storage_seed,
            })
            .await?;
        self.finish_navigation(reply).await.map(Some)
    }

    pub(super) async fn tick_frame_adapter_result(
        &self,
        frame_id: u64,
        advance_ms: u64,
        run_raf: bool,
    ) -> Result<crate::adapter::FrameTickResult, HostError> {
        let out = self
            .tick_frame_with_raf(frame_id, advance_ms, run_raf)
            .await?;
        Ok(crate::adapter::FrameTickResult {
            frame_id: out.frame_id,
            pending_subresources: out.pending_subresources,
            pending_timers: out.pending_timers,
            pending_raf: out.pending_raf,
            mutation_seq: out.mutation_seq,
            next_due_ms: out.next_due_ms,
            last_script_error: out.last_script_error,
            navigate_url: out.navigate_url,
            navigate_replace: out.navigate_replace,
            cancelled_fetch_ids: out.cancelled_fetch_ids,
        })
    }

    /// Abort specific in-flight host network tasks for `frame_id`.
    pub fn cancel_fetches_sync(&self, frame_id: u64, request_ids: &[u64]) {
        if request_ids.is_empty() {
            return;
        }
        if let Ok(mut map) = self.in_flight_fetches.lock() {
            for &req_id in request_ids {
                if let Some(handle) = map.remove(&(frame_id, req_id)) {
                    handle.abort();
                }
            }
        }
    }

    /// Abort all in-flight host network tasks for `frame_id` (on navigation or tab close).
    pub fn cancel_all_fetches_sync(&self, frame_id: u64) {
        if let Ok(mut map) = self.in_flight_fetches.lock() {
            let keys: Vec<(u64, u64)> = map
                .keys()
                .copied()
                .filter(|(fid, _)| *fid == frame_id)
                .collect();
            for key in keys {
                if let Some(handle) = map.remove(&key) {
                    handle.abort();
                }
            }
        }
        if let Ok(mut limiters) = self.frame_fetch_limiters.lock() {
            limiters.remove(&frame_id);
        }
    }

    /// Return the number of background `Fetch` tasks currently in flight for `frame_id`.
    #[must_use]
    pub fn in_flight_fetch_count(&self, frame_id: u64) -> usize {
        self.in_flight_fetches
            .lock()
            .map(|m| m.keys().filter(|(fid, _)| *fid == frame_id).count())
            .unwrap_or(0)
    }

    pub(super) async fn frame_committed_origins(
        &self,
        frame_id: u64,
    ) -> std::collections::HashSet<String> {
        self.state
            .lock()
            .await
            .frames
            .get(&frame_id)
            .map(|m| m.committed_origins.clone())
            .unwrap_or_default()
    }

    pub(super) async fn record_committed_frame_origin(&self, frame_id: u64, url: &str) {
        let Some(origin) = super::net_bridge::parse_origin(url)
            .as_ref()
            .map(super::net_bridge::format_origin)
        else {
            return;
        };
        if let Some(meta) = self.state.lock().await.frames.get_mut(&frame_id) {
            meta.committed_origins.insert(origin);
        }
    }

    pub(super) async fn record_committed_opaque_origin(&self, frame_id: u64) {
        if let Some(meta) = self.state.lock().await.frames.get_mut(&frame_id) {
            meta.committed_origins.insert("null".to_owned());
        }
    }

    /// Spawn each `Fetch` hint as an independent, cancellable background task enforcing
    /// per-tab (64) and per-host (6) concurrency and streaming each response immediately.
    /// Returns a `Notify` signalled once all hints in this batch finish.
    pub async fn spawn_background_fetches(
        &self,
        frame_id: u64,
        hints: Vec<WireSubresourceHint>,
    ) -> Arc<tokio::sync::Notify> {
        let done_notify = Arc::new(tokio::sync::Notify::new());
        if hints.is_empty() {
            done_notify.notify_waiters();
            return done_notify;
        }
        let base_url = self.frame_url(frame_id).await.unwrap_or_default();
        let Ok(client) = self.net_client.clone() else {
            self.push_failed_fetch_hints(frame_id, &hints).await;
            done_notify.notify_waiters();
            return done_notify;
        };
        let committed_origins = Arc::new(self.frame_committed_origins(frame_id).await);
        let max_bytes = self.max_subresource_bytes();
        let remaining = Arc::new(AtomicUsize::new(hints.len()));
        for hint in hints {
            let host_key = host_key_for_url(&base_url, &hint.raw_url);
            let (host_sem, tab_sem) = self
                .frame_fetch_limiters
                .lock()
                .map(|mut map| map.entry(frame_id).or_default().permits_for_host(&host_key))
                .unwrap_or_else(|_| TabFetchLimiter::default().permits_for_host(&host_key));
            let adapter = self.clone();
            let client_c = client.clone();
            let base_c = base_url.clone();
            let origins_c = Arc::clone(&committed_origins);
            let rem_c = Arc::clone(&remaining);
            let notify_c = Arc::clone(&done_notify);
            let req_key = hint.request_id.unwrap_or_else(|| {
                self.next_stream_id.fetch_add(1, Ordering::Relaxed) | (1u64 << 63)
            });
            let handle = tokio::spawn(async move {
                let _permits = acquire_fetch_permits(host_sem, tab_sem).await;
                let item = fetch_single_hint(
                    &client_c,
                    &base_c,
                    &origins_c,
                    hint,
                    adapter.fetch_https,
                    &adapter.profile_id,
                    max_bytes,
                )
                .await;
                if let Some(fetched) = item {
                    if fetched.status == 0 {
                        adapter.subresource_errors.fetch_add(1, Ordering::Relaxed);
                    }
                    let _ = adapter
                        .push_fetched_subresource(frame_id, &base_c, &fetched)
                        .await;
                }
                if let Ok(mut map) = adapter.in_flight_fetches.lock() {
                    map.remove(&(frame_id, req_key));
                }
                if rem_c.fetch_sub(1, Ordering::AcqRel) == 1 {
                    notify_c.notify_waiters();
                }
            });
            if let Ok(mut map) = self.in_flight_fetches.lock() {
                map.insert((frame_id, req_key), handle.abort_handle());
            }
        }
        done_notify
    }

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
            match Box::pin(bridge.route_and_commit_child(
                tab_id,
                frame_id,
                iframe_slot,
                item.iframe_size,
                base_url,
                &item.raw_url,
                &child_url,
                html,
            ))
            .await
            {
                Ok(Some(binding)) => {
                    // Single execution: send only a lightweight placeholder to the parent renderer.
                    let sid = self.next_stream_id.fetch_add(1, Ordering::Relaxed);
                    let mut h = build_subresource_headers(item, frame_id);
                    h.push(("content-type".to_owned(), "text/html".to_owned()));
                    h.push((
                        "x-axp-oopif-frame-id".to_owned(),
                        binding.child_frame_id.to_string(),
                    ));
                    h.push(("x-axp-oopif-origin".to_owned(), binding.origin.clone()));
                    h.push((
                        "x-axp-oopif-slot".to_owned(),
                        binding.iframe_slot.to_string(),
                    ));
                    let placeholder = b"<!doctype html><body></body>";
                    let _ = self
                        .push_subresource_with_headers(sid, 200, h, placeholder)
                        .await;
                    return true;
                }
                Ok(None) => {}
                Err(_) => {
                    let sid = self.next_stream_id.fetch_add(1, Ordering::Relaxed);
                    let mut h = build_subresource_headers(item, frame_id);
                    h.push(("content-type".to_owned(), "text/html".to_owned()));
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

    async fn push_fetched_subresource(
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
            Ok((writes, child_writes)) => {
                self.persist_local_storage_writes(base_url, writes);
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

    async fn push_failed_fetch_hints(&self, frame_id: u64, hints: &[WireSubresourceHint]) {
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
        let mut total_pushed = 0u64;
        while let Some((_, item)) = rx.recv().await {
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
