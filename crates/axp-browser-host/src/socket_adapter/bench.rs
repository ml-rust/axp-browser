//! Host-side benchmark-mode RPC helpers and multi-round subresource draining
//! for [`SocketPairAdapter`].

use std::collections::HashSet;
use std::sync::atomic::Ordering;

use axp_browser_ipc::{
    HostToRenderer, MAX_BENCH_SUBRESOURCE_HINTS, MAX_SUBRESOURCE_HINTS, RendererToHost,
    WireSubresourceHint, WireSubresourceKind,
};

use super::adapter::SocketPairAdapter;
use super::net_bridge::{
    FetchedSubresource, MAX_BENCH_SUBRESOURCE_BYTES, MAX_SUBRESOURCE_BYTES,
    build_subresource_headers, failed_fetch_subresource, fetch_page_subresources_with_limit,
};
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

    /// Advance a frame's event loop, draining due timers and optionally one `rAF` wave when `run_raf` is `true`.
    pub async fn tick_frame_with_raf(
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
            } => Ok(TickFrameOutcome {
                frame_id,
                pending_subresources,
                pending_timers,
                pending_raf,
                mutation_seq,
                next_due_ms,
                last_script_error,
                navigate_url,
                navigate_replace,
            }),
            other => Err(unexpected_or_error(other, "TickFrameResult")),
        }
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
        })
    }

    async fn push_fetched_subresource(
        &self,
        frame_id: u64,
        base_url: &str,
        item: &FetchedSubresource,
    ) -> bool {
        if item.kind == WireSubresourceKind::Document
            && (200..300).contains(&item.status)
            && let Some(resolved) =
                super::net_bridge::resolve_subresource_url(base_url, &item.raw_url)
        {
            self.record_committed_frame_origin(frame_id, &resolved)
                .await;
        }
        let stream_id = self.next_stream_id.fetch_add(1, Ordering::Relaxed);
        let headers = build_subresource_headers(item, frame_id);
        match self
            .push_subresource_with_headers(stream_id, item.status, headers, &item.body)
            .await
        {
            Ok(writes) => {
                self.persist_local_storage_writes(base_url, writes);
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

    /// Fetch and push a single batch of subresources for `frame_id` without ticking the event loop.
    pub async fn fetch_and_push_subresources_batch(
        &self,
        frame_id: u64,
        hints: Vec<WireSubresourceHint>,
    ) -> Result<u64, HostError> {
        if hints.is_empty() {
            return Ok(0);
        }
        let base_url = self.frame_url(frame_id).await.unwrap_or_default();
        let Ok(client) = &self.net_client else {
            self.push_failed_fetch_hints(frame_id, &hints).await;
            return Ok(0);
        };
        let max_bytes = self.max_subresource_bytes();
        let committed_origins = self.frame_committed_origins(frame_id).await;
        let (fetched, fetch_failures) = fetch_page_subresources_with_limit(
            client,
            &base_url,
            &committed_origins,
            hints,
            self.fetch_https,
            &self.profile_id,
            max_bytes,
        )
        .await;
        self.subresource_errors
            .fetch_add(fetch_failures, Ordering::Relaxed);
        let mut total_pushed = 0u64;
        for item in fetched {
            if self
                .push_fetched_subresource(frame_id, &base_url, &item)
                .await
            {
                total_pushed = total_pushed.saturating_add(1);
            }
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
                let is_doc_or_fetch = matches!(
                    hint.kind,
                    WireSubresourceKind::Document | WireSubresourceKind::Fetch
                );
                let method = hint.method.as_deref().unwrap_or("GET").to_ascii_uppercase();
                let resolved = super::net_bridge::resolve_subresource_url(&base_url, &hint.raw_url)
                    .unwrap_or_else(|| hint.raw_url.clone());
                if is_doc_or_fetch || seen.insert((method, resolved)) {
                    batch.push(hint);
                }
            }
            queue = remaining;
            if batch.is_empty() {
                break;
            }
            let Ok(client) = &self.net_client else {
                self.push_failed_fetch_hints(frame_id, &batch).await;
                self.push_failed_fetch_hints(frame_id, &queue).await;
                queue.clear();
                break;
            };
            let max_bytes = self.max_subresource_bytes();
            let committed_origins = self.frame_committed_origins(frame_id).await;
            let (fetched, fetch_failures) = fetch_page_subresources_with_limit(
                client,
                &base_url,
                &committed_origins,
                batch,
                self.fetch_https,
                &self.profile_id,
                max_bytes,
            )
            .await;
            self.subresource_errors
                .fetch_add(fetch_failures, Ordering::Relaxed);
            for item in fetched {
                if self
                    .push_fetched_subresource(frame_id, &base_url, &item)
                    .await
                {
                    total_pushed = total_pushed.saturating_add(1);
                }
            }
            let tick = self.tick_frame(frame_id, 0).await?;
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
    /// are discovered or [`MAX_SUBRESOURCE_ROUNDS`] rounds complete.
    pub async fn drain_subresources_or_nav(
        &self,
        frame_id: u64,
        initial_hints: Vec<WireSubresourceHint>,
    ) -> Result<(u64, Option<(String, bool)>), HostError> {
        let (pushed, nav, _remaining) = self
            .drain_subresources_step(frame_id, initial_hints)
            .await?;
        Ok((pushed, nav))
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
