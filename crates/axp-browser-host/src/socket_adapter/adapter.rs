//! `SocketPairAdapter` multiplexing `EngineAdapter` calls over framed Unix IPC.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use axp_browser_ipc::{
    FramedReader, FramedTransport, FramedWriter, HostToRenderer, IpcError,
    MAX_SUBRESOURCE_CHUNK_BYTES, MAX_SUBRESOURCE_HINTS, RendererToHost, WireNodeRef,
    WireObservation, WireRequest, WireResponse,
};
use axp_browser_net::{CookieJar, NetworkClient};
use tokio::sync::{Mutex, oneshot};

use super::net_bridge::{
    OriginTuple, build_default_network_client, build_default_network_client_with_jar,
    build_loopback_network_client, build_loopback_network_client_with_jar,
    build_subresource_headers, check_same_origin_post, check_subresource_ack, execute_host_post,
    expect_navigated, fetch_document_html, fetch_page_subresources, host_error_to_wire,
    nav_to_wire, parse_origin, require_network_client, should_fetch_url, unexpected_or_error,
};
use crate::adapter::{
    ActRequest, ActionResult, CaptureResult, EngineAdapter, NavigatedState, WatermarkState,
};
use crate::cache::{ObservationCache, ObserveConsistency};
use crate::error::HostError;
use crate::validity::NodeValidityTable;

#[derive(Debug, Default)]
struct PendingState {
    closed: Option<String>,
    waiters: HashMap<u64, oneshot::Sender<Result<RendererToHost, HostError>>>,
}

struct PendingGuard {
    pending: Arc<Mutex<PendingState>>,
    request_id: u64,
    armed: bool,
}

impl Drop for PendingGuard {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        if let Ok(mut pending) = self.pending.try_lock() {
            pending.waiters.remove(&self.request_id);
        } else if let Ok(handle) = tokio::runtime::Handle::try_current() {
            let pending = Arc::clone(&self.pending);
            let request_id = self.request_id;
            handle.spawn(async move {
                pending.lock().await.waiters.remove(&request_id);
            });
        }
    }
}

#[derive(Debug, Clone)]
struct FrameMeta {
    tab_id: u64,
    origin_id: u64,
    document_epoch: u64,
    origin: Option<OriginTuple>,
}

#[derive(Debug, Default)]
struct AdapterState {
    frames: HashMap<u64, FrameMeta>,
    validity: NodeValidityTable,
    cache: ObservationCache,
}

/// Host-side `EngineAdapter` backed by a connected `FramedTransport` `socketpair`.
pub struct SocketPairAdapter {
    next_request_id: AtomicU64,
    next_stream_id: AtomicU64,
    subresource_errors: AtomicU64,
    writer: Arc<Mutex<FramedWriter>>,
    pending: Arc<Mutex<PendingState>>,
    state: Arc<Mutex<AdapterState>>,
    net_client: Result<NetworkClient, String>,
    fetch_https: bool,
}

impl SocketPairAdapter {
    /// Construct a fail-closed `SocketPairAdapter` with the default `PublicOnly` `NetworkClient`.
    ///
    /// Fetches both `http://` and `https://` document URLs through the strict SSRF-filtered client.
    #[must_use]
    pub fn new(transport: FramedTransport) -> Self {
        Self::build_with_net_client(transport, build_default_network_client(), true)
    }

    /// Construct a `SocketPairAdapter` allowing loopback HTTP for local fixtures and tests.
    ///
    /// Fetches `http://` document URLs through an `AllowLoopback` client and passes `html: None`
    /// for `https://` URLs so synthetic test domains do not trigger DNS lookups.
    #[must_use]
    pub fn for_loopback(transport: FramedTransport) -> Self {
        Self::build_with_net_client(transport, build_loopback_network_client(), false)
    }

    /// Construct a `SocketPairAdapter` with an explicit caller-supplied `NetworkClient`.
    ///
    /// Fetches both `http://` and `https://` document URLs through `net_client`.
    #[must_use]
    pub fn with_network_client(transport: FramedTransport, net_client: NetworkClient) -> Self {
        Self::build_with_net_client(transport, Ok(net_client), true)
    }

    /// Construct a `SocketPairAdapter` sharing a caller-owned `CookieJar`.
    #[must_use]
    pub fn with_cookie_jar(
        transport: FramedTransport,
        allow_loopback: bool,
        cookie_jar: Arc<std::sync::Mutex<CookieJar>>,
    ) -> Self {
        if allow_loopback {
            Self::build_with_net_client(
                transport,
                build_loopback_network_client_with_jar(cookie_jar),
                false,
            )
        } else {
            Self::build_with_net_client(
                transport,
                build_default_network_client_with_jar(cookie_jar),
                true,
            )
        }
    }

    fn build_with_net_client(
        transport: FramedTransport,
        net_client: Result<NetworkClient, String>,
        fetch_https: bool,
    ) -> Self {
        let (reader, writer) = transport.into_split();
        let pending: Arc<Mutex<PendingState>> = Arc::new(Mutex::new(PendingState::default()));
        let pending_bg = Arc::clone(&pending);
        tokio::spawn(async move {
            run_mux_reader(reader, pending_bg).await;
        });
        Self {
            next_request_id: AtomicU64::new(1),
            next_stream_id: AtomicU64::new(1),
            subresource_errors: AtomicU64::new(0),
            writer: Arc::new(Mutex::new(writer)),
            pending,
            state: Arc::new(Mutex::new(AdapterState::default())),
            net_client,
            fetch_https,
        }
    }

    /// Perform the host handshake and return a fail-closed `PublicOnly` `SocketPairAdapter`.
    pub async fn connect(
        mut transport: FramedTransport,
        build_id: &str,
    ) -> Result<Self, HostError> {
        transport.handshake_host(build_id).await.map_err(map_ipc)?;
        Ok(Self::new(transport))
    }

    /// Perform the host handshake and return a loopback-enabled `SocketPairAdapter` for tests.
    pub async fn connect_loopback(
        mut transport: FramedTransport,
        build_id: &str,
    ) -> Result<Self, HostError> {
        transport.handshake_host(build_id).await.map_err(map_ipc)?;
        Ok(Self::for_loopback(transport))
    }

    /// Perform the host handshake and return a `SocketPairAdapter` sharing `cookie_jar`.
    pub async fn connect_with_cookie_jar(
        mut transport: FramedTransport,
        build_id: &str,
        allow_loopback: bool,
        cookie_jar: Arc<std::sync::Mutex<CookieJar>>,
    ) -> Result<Self, HostError> {
        transport.handshake_host(build_id).await.map_err(map_ipc)?;
        Ok(Self::with_cookie_jar(transport, allow_loopback, cookie_jar))
    }

    /// Wrap an already-handshaked Unix stream in non-blocking mode and start the mux reader.
    #[cfg(unix)]
    pub fn from_stream(stream: std::os::unix::net::UnixStream) -> Result<Self, HostError> {
        stream
            .set_nonblocking(true)
            .map_err(|err| HostError::Ipc(err.to_string()))?;
        let tokio_stream = tokio::net::UnixStream::from_std(stream)
            .map_err(|err| HostError::Ipc(err.to_string()))?;
        Ok(Self::new(FramedTransport::new(tokio_stream)))
    }

    /// Register expected frame identity metadata before observing a pre-existing frame.
    pub async fn register_frame(
        &self,
        tab_id: u64,
        frame_id: u64,
        origin_id: u64,
        document_epoch: u64,
    ) {
        let mut state = self.state.lock().await;
        state.frames.insert(
            frame_id,
            FrameMeta {
                tab_id,
                origin_id,
                document_epoch,
                origin: None,
            },
        );
    }

    /// Observe `frame_id` honoring `ObserveConsistency` against the local cache.
    pub async fn observe_with_consistency(
        &self,
        frame_id: u64,
        consistency: ObserveConsistency,
        max_nodes: u32,
    ) -> Result<WireObservation, HostError> {
        match consistency {
            ObserveConsistency::Cached => {
                if let Some(cached) = self.state.lock().await.cache.get(frame_id) {
                    return Ok(WireObservation::Patch(cached.patch.clone()));
                }
                self.observe(frame_id, None, max_nodes).await
            }
            ObserveConsistency::Consistent | ObserveConsistency::Settled => {
                let (confirm_timeout, last_known_rev) = {
                    let state = self.state.lock().await;
                    let rev = state
                        .cache
                        .get(frame_id)
                        .map_or(0, |entry| entry.mutation_seq);
                    (state.cache.confirm_timeout(), rev)
                };
                let wm = tokio::time::timeout(confirm_timeout, self.watermark(frame_id))
                    .await
                    .map_err(|_| HostError::RendererUnresponsive { last_known_rev })??;
                {
                    let mut state = self.state.lock().await;
                    if let Some(cached) =
                        state
                            .cache
                            .get_if_fresh(frame_id, wm.document_epoch, wm.mutation_seq)
                    {
                        return Ok(WireObservation::Patch(cached.patch.clone()));
                    }
                    state.cache.invalidate_frame(frame_id);
                }
                tokio::time::timeout(confirm_timeout, self.observe(frame_id, None, max_nodes))
                    .await
                    .map_err(|_| HostError::RendererUnresponsive { last_known_rev })?
            }
        }
    }

    /// Return the number of live entries stored in the host `NodeValidityTable` for `frame_id`.
    pub async fn validity_len(&self, frame_id: u64) -> usize {
        self.state.lock().await.validity.frame_len(frame_id)
    }

    /// Return the number of subresource push attempts that failed over IPC.
    #[must_use]
    pub fn subresource_error_count(&self) -> u64 {
        self.subresource_errors.load(Ordering::Relaxed)
    }

    /// Push a host-fetched subresource response over the live IPC transport in bounded chunks.
    pub async fn push_subresource(
        &self,
        stream_id: u64,
        url: &str,
        content_type: &str,
        bytes: &[u8],
    ) -> Result<(), HostError> {
        let headers = vec![
            ("x-axp-url".to_owned(), url.to_owned()),
            ("content-type".to_owned(), content_type.to_owned()),
        ];
        self.push_subresource_with_headers(stream_id, headers, bytes)
            .await
    }

    async fn push_subresource_with_headers(
        &self,
        stream_id: u64,
        headers: Vec<(String, String)>,
        bytes: &[u8],
    ) -> Result<(), HostError> {
        let reply = self
            .call(HostToRenderer::SubresourceHeaders {
                stream_id,
                status: 200,
                headers,
                total_len: Some(bytes.len() as u64),
            })
            .await?;
        check_subresource_ack(reply, stream_id)?;

        let chunks: Vec<&[u8]> = if bytes.is_empty() {
            vec![&[]]
        } else {
            bytes.chunks(MAX_SUBRESOURCE_CHUNK_BYTES).collect()
        };
        let last_idx = chunks.len().saturating_sub(1);
        for (idx, chunk) in chunks.into_iter().enumerate() {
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
            check_subresource_ack(reply, stream_id)?;
        }
        Ok(())
    }

    async fn fetch_html_for_url(&self, url: &str) -> Result<Option<String>, HostError> {
        if !should_fetch_url(url, self.fetch_https) {
            return Ok(None);
        }
        let client = require_network_client(&self.net_client)?;
        fetch_document_html(client, url, self.fetch_https).await
    }

    async fn call(&self, command: HostToRenderer) -> Result<RendererToHost, HostError> {
        let request_id = self.next_request_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        {
            let mut pending = self.pending.lock().await;
            if pending.closed.is_some() {
                return Err(HostError::TransportClosed);
            }
            pending.waiters.insert(request_id, tx);
        }
        let mut guard = PendingGuard {
            pending: Arc::clone(&self.pending),
            request_id,
            armed: true,
        };

        let request = WireRequest {
            request_id,
            command,
        };
        if let Err(err) = self.writer.lock().await.send_request(&request).await {
            self.pending.lock().await.waiters.remove(&request_id);
            guard.armed = false;
            return Err(map_ipc(err));
        }
        let result = rx.await;
        guard.armed = false;
        result.map_err(|_| HostError::TransportClosed)?
    }

    async fn cleanup_tab(&self, tab_id: u64) {
        let mut state = self.state.lock().await;
        state.cache.invalidate_tab(tab_id);
        let removed: Vec<u64> = state
            .frames
            .iter()
            .filter_map(|(&fid, meta)| (meta.tab_id == tab_id).then_some(fid))
            .collect();
        for fid in removed {
            state.frames.remove(&fid);
            state.validity.remove_frame(fid);
        }
    }

    async fn record_frame_nav(&self, nav: &NavigatedState) {
        let mut state = self.state.lock().await;
        state.frames.insert(
            nav.frame_id,
            FrameMeta {
                tab_id: nav.tab_id,
                origin_id: nav.origin_id,
                document_epoch: nav.document_epoch,
                origin: parse_origin(&nav.url),
            },
        );
        state.cache.invalidate_frame(nav.frame_id);
    }

    async fn validate_and_cache_observation(
        &self,
        frame_id: u64,
        observation: WireObservation,
    ) -> Result<WireObservation, HostError> {
        if let WireObservation::Patch(ref patch) = observation {
            let mut state = self.state.lock().await;
            let meta = state
                .frames
                .get(&frame_id)
                .ok_or(HostError::UnknownFrame(frame_id))?;
            let (origin_id, document_epoch, tab_id) =
                (meta.origin_id, meta.document_epoch, meta.tab_id);
            state
                .validity
                .apply_and_check_patch(frame_id, origin_id, document_epoch, patch)?;
            state.cache.insert(tab_id, patch.clone());
        }
        Ok(observation)
    }

    async fn check_post_same_origin(
        &self,
        frame_id: u64,
        target_url: &str,
    ) -> Result<String, HostError> {
        let state = self.state.lock().await;
        let frame_origin = state
            .frames
            .get(&frame_id)
            .and_then(|meta| meta.origin.as_ref());
        check_same_origin_post(frame_id, frame_origin, target_url)
    }

    async fn finish_navigation(&self, reply: RendererToHost) -> Result<NavigatedState, HostError> {
        let (nav, mut subresources) = expect_navigated(reply)?;
        self.record_frame_nav(&nav).await;
        if subresources.is_empty() {
            return Ok(nav);
        }
        subresources.truncate(MAX_SUBRESOURCE_HINTS);
        if let Ok(client) = &self.net_client {
            let fetched =
                fetch_page_subresources(client, &nav.url, subresources, self.fetch_https).await;
            for item in fetched {
                let stream_id = self.next_stream_id.fetch_add(1, Ordering::Relaxed);
                let headers = build_subresource_headers(&item, nav.frame_id);
                if self
                    .push_subresource_with_headers(stream_id, headers, &item.body)
                    .await
                    .is_err()
                {
                    self.subresource_errors.fetch_add(1, Ordering::Relaxed);
                }
            }
        }
        Ok(nav)
    }
}

impl EngineAdapter for SocketPairAdapter {
    async fn open_url(&self, tab_id: u64, url: &str) -> Result<NavigatedState, HostError> {
        let html = self.fetch_html_for_url(url).await?;
        let reply = self
            .call(HostToRenderer::OpenUrl {
                tab_id,
                url: url.to_string(),
                html,
            })
            .await?;
        self.finish_navigation(reply).await
    }

    async fn navigate(
        &self,
        tab_id: u64,
        frame_id: u64,
        url: &str,
    ) -> Result<NavigatedState, HostError> {
        let html = self.fetch_html_for_url(url).await?;
        let reply = self
            .call(HostToRenderer::Navigate {
                tab_id,
                frame_id,
                url: url.to_string(),
                html,
            })
            .await?;
        self.finish_navigation(reply).await
    }

    async fn watermark(&self, frame_id: u64) -> Result<WatermarkState, HostError> {
        match self.call(HostToRenderer::Watermark { frame_id }).await? {
            RendererToHost::Watermark {
                frame_id,
                document_epoch,
                mutation_seq,
                cursor,
            } => Ok(WatermarkState {
                frame_id,
                document_epoch,
                mutation_seq,
                cursor,
            }),
            other => Err(unexpected_or_error(other, "Watermark")),
        }
    }

    async fn observe(
        &self,
        frame_id: u64,
        since_cursor: Option<u64>,
        max_nodes: u32,
    ) -> Result<WireObservation, HostError> {
        let reply = self
            .call(HostToRenderer::Observe {
                frame_id,
                since_cursor,
                max_nodes,
            })
            .await?;
        match reply {
            RendererToHost::Observation(obs) => {
                self.validate_and_cache_observation(frame_id, obs).await
            }
            other => Err(unexpected_or_error(other, "Observation")),
        }
    }

    async fn find(
        &self,
        frame_id: u64,
        query: &str,
        limit: u32,
    ) -> Result<Vec<WireNodeRef>, HostError> {
        let reply = self
            .call(HostToRenderer::Find {
                frame_id,
                query: query.to_string(),
                limit,
            })
            .await?;
        match reply {
            RendererToHost::FindResult { matches, .. } => Ok(matches),
            other => Err(unexpected_or_error(other, "FindResult")),
        }
    }

    async fn act(&self, request: ActRequest) -> Result<ActionResult, HostError> {
        let reply = self
            .call(HostToRenderer::Act {
                frame_id: request.frame_id,
                origin_id: request.origin_id,
                document_epoch: request.document_epoch,
                control_generation: request.control_generation,
                slot_index: request.slot_index,
                slot_generation: request.slot_generation,
                op: request.op,
            })
            .await?;
        match reply {
            RendererToHost::ActionOutcome {
                applied,
                mutation_seq,
                detail,
            } => Ok(ActionResult {
                applied,
                mutation_seq,
                detail,
            }),
            RendererToHost::HttpPostRequest {
                url,
                payload_json,
                mutation_seq,
            } => {
                let initiator_origin = self.check_post_same_origin(request.frame_id, &url).await?;
                let client = require_network_client(&self.net_client)?;
                execute_host_post(
                    client,
                    &url,
                    &payload_json,
                    mutation_seq,
                    Some(initiator_origin),
                )
                .await
            }
            other => Err(unexpected_or_error(other, "ActionOutcome")),
        }
    }

    async fn push_control_generation(&self, control_generation: u64) -> Result<u64, HostError> {
        let reply = self
            .call(HostToRenderer::PushControlGeneration { control_generation })
            .await?;
        match reply {
            RendererToHost::ControlGenAck { control_generation } => Ok(control_generation),
            other => Err(unexpected_or_error(other, "ControlGenAck")),
        }
    }

    async fn capture(
        &self,
        frame_id: u64,
        max_width: u32,
        max_height: u32,
    ) -> Result<CaptureResult, HostError> {
        let reply = self
            .call(HostToRenderer::Capture {
                frame_id,
                max_width,
                max_height,
            })
            .await?;
        match reply {
            RendererToHost::CaptureFrame {
                width,
                height,
                rgba,
            } => Ok(CaptureResult {
                width,
                height,
                rgba,
            }),
            other => Err(unexpected_or_error(other, "CaptureFrame")),
        }
    }

    async fn close(&self, tab_id: u64) -> Result<(), HostError> {
        let reply = match self.call(HostToRenderer::Close { tab_id }).await {
            Ok(reply) => reply,
            Err(HostError::TransportClosed) => {
                self.cleanup_tab(tab_id).await;
                return Err(HostError::TransportClosed);
            }
            Err(err) => return Err(err),
        };
        match reply {
            RendererToHost::Closed { .. } => {
                self.cleanup_tab(tab_id).await;
                Ok(())
            }
            other => Err(unexpected_or_error(other, "Closed")),
        }
    }
}

/// Child-side IPC loop serving `WireRequest` messages via `adapter`.
pub async fn serve_renderer_loop<A: EngineAdapter>(
    mut transport: FramedTransport,
    adapter: A,
) -> Result<(), HostError> {
    loop {
        let request = match transport.recv_request().await {
            Ok(req) => req,
            Err(IpcError::TransportClosed) => return Ok(()),
            Err(err) => return Err(map_ipc(err)),
        };
        let response = WireResponse {
            request_id: request.request_id,
            reply: dispatch_command(&adapter, request.command).await,
        };
        if let Err(err) = transport.send_response(&response).await {
            if matches!(err, IpcError::TransportClosed) {
                return Ok(());
            }
            return Err(map_ipc(err));
        }
    }
}

async fn run_mux_reader(mut reader: FramedReader, pending: Arc<Mutex<PendingState>>) {
    loop {
        match reader.recv_response().await {
            Ok(response) => {
                if let Some(tx) = pending.lock().await.waiters.remove(&response.request_id) {
                    let _ = tx.send(Ok(response.reply));
                }
            }
            Err(err) => {
                let is_closed = matches!(err, IpcError::TransportClosed);
                let err_msg = err.to_string();
                let mut pending = pending.lock().await;
                pending.closed = Some(err_msg.clone());
                for (_, tx) in pending.waiters.drain() {
                    let mapped = if is_closed {
                        HostError::TransportClosed
                    } else {
                        HostError::Ipc(err_msg.clone())
                    };
                    let _ = tx.send(Err(mapped));
                }
                return;
            }
        }
    }
}

async fn dispatch_command<A: EngineAdapter>(
    adapter: &A,
    command: HostToRenderer,
) -> RendererToHost {
    let result = match command {
        HostToRenderer::OpenUrl { tab_id, url, .. } => {
            adapter.open_url(tab_id, &url).await.map(nav_to_wire)
        }
        HostToRenderer::Navigate {
            tab_id,
            frame_id,
            url,
            ..
        } => adapter
            .navigate(tab_id, frame_id, &url)
            .await
            .map(nav_to_wire),
        HostToRenderer::Watermark { frame_id } => {
            adapter
                .watermark(frame_id)
                .await
                .map(|wm| RendererToHost::Watermark {
                    frame_id: wm.frame_id,
                    document_epoch: wm.document_epoch,
                    mutation_seq: wm.mutation_seq,
                    cursor: wm.cursor,
                })
        }
        HostToRenderer::Observe {
            frame_id,
            since_cursor,
            max_nodes,
        } => adapter
            .observe(frame_id, since_cursor, max_nodes)
            .await
            .map(RendererToHost::Observation),
        HostToRenderer::Find {
            frame_id,
            query,
            limit,
        } => adapter
            .find(frame_id, &query, limit)
            .await
            .map(|matches| RendererToHost::FindResult { frame_id, matches }),
        HostToRenderer::Act {
            frame_id,
            origin_id,
            document_epoch,
            control_generation,
            slot_index,
            slot_generation,
            op,
        } => adapter
            .act(ActRequest {
                frame_id,
                origin_id,
                document_epoch,
                control_generation,
                slot_index,
                slot_generation,
                op,
            })
            .await
            .map(|outcome| RendererToHost::ActionOutcome {
                applied: outcome.applied,
                mutation_seq: outcome.mutation_seq,
                detail: outcome.detail,
            }),
        HostToRenderer::PushControlGeneration { control_generation } => adapter
            .push_control_generation(control_generation)
            .await
            .map(|cg| RendererToHost::ControlGenAck {
                control_generation: cg,
            }),
        HostToRenderer::Capture {
            frame_id,
            max_width,
            max_height,
        } => adapter
            .capture(frame_id, max_width, max_height)
            .await
            .map(|frame| RendererToHost::CaptureFrame {
                width: frame.width,
                height: frame.height,
                rgba: frame.rgba,
            }),
        HostToRenderer::Close { tab_id } => adapter
            .close(tab_id)
            .await
            .map(|()| RendererToHost::Closed { tab_id }),
        HostToRenderer::SubresourceHeaders { .. } | HostToRenderer::SubresourceChunk { .. } => {
            Err(HostError::UnexpectedReply("SubresourceStream"))
        }
    };

    result.unwrap_or_else(host_error_to_wire)
}

fn map_ipc(err: IpcError) -> HostError {
    match err {
        IpcError::TransportClosed => HostError::TransportClosed,
        other => HostError::Ipc(other.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use std::net::SocketAddr;

    use axp_browser_ipc::{
        FramedTransport, HostToRenderer, MAX_SUBRESOURCE_HINTS, RendererToHost, WireResponse,
        WireSubresourceHint, WireSubresourceKind,
    };
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use super::SocketPairAdapter;
    use crate::adapter::EngineAdapter;

    async fn spawn_ok_http_server() -> (SocketAddr, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind loopback listener");
        let addr = listener.local_addr().expect("listener addr");
        let handle = tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let mut buf = [0u8; 1024];
                    let _ = stream.read(&mut buf).await;
                    let resp = "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok";
                    let _ = stream.write_all(resp.as_bytes()).await;
                    let _ = stream.shutdown().await;
                });
            }
        });
        (addr, handle)
    }

    async fn run_fake_child(
        mut child: FramedTransport,
        url: String,
        hint_count: usize,
        accept_subresources: bool,
    ) -> usize {
        let mut header_count = 0usize;
        while let Ok(req) = child.recv_request().await {
            let reply = match req.command {
                HostToRenderer::OpenUrl { tab_id, .. } => {
                    let subresources = (0..hint_count)
                        .map(|i| WireSubresourceHint {
                            kind: WireSubresourceKind::Image,
                            raw_url: format!("/r{i}"),
                        })
                        .collect();
                    RendererToHost::Navigated {
                        tab_id,
                        frame_id: 1,
                        origin_id: 1,
                        document_epoch: 1,
                        url: url.clone(),
                        subresources,
                    }
                }
                HostToRenderer::SubresourceHeaders { .. } => {
                    header_count += 1;
                    RendererToHost::ActionOutcome {
                        applied: accept_subresources,
                        mutation_seq: 1,
                        detail: (!accept_subresources).then(|| "rejected".to_owned()),
                    }
                }
                HostToRenderer::SubresourceChunk { .. } => RendererToHost::ActionOutcome {
                    applied: accept_subresources,
                    mutation_seq: 1,
                    detail: None,
                },
                _ => RendererToHost::Error {
                    code: 4,
                    message: "unexpected command".to_owned(),
                },
            };
            let resp = WireResponse {
                request_id: req.request_id,
                reply,
            };
            if child.send_response(&resp).await.is_err() {
                break;
            }
        }
        header_count
    }

    #[tokio::test]
    async fn finish_navigation_clamps_subresource_hints_to_max() {
        let (addr, server) = spawn_ok_http_server().await;
        let url = format!("http://{addr}/");
        let (host_transport, child_transport) = FramedTransport::pair().expect("transport pair");
        let adapter = SocketPairAdapter::for_loopback(host_transport);
        let child_task = tokio::spawn(run_fake_child(
            child_transport,
            url.clone(),
            MAX_SUBRESOURCE_HINTS + 10,
            true,
        ));

        let nav = adapter.open_url(1, &url).await.expect("open_url succeeds");
        assert_eq!(nav.frame_id, 1);
        assert_eq!(adapter.subresource_error_count(), 0);

        drop(adapter);
        let pushed_streams = child_task.await.expect("child task joins");
        server.abort();
        assert_eq!(pushed_streams, MAX_SUBRESOURCE_HINTS);
    }

    #[tokio::test]
    async fn finish_navigation_counts_subresource_push_errors() {
        let (addr, server) = spawn_ok_http_server().await;
        let url = format!("http://{addr}/");
        let (host_transport, child_transport) = FramedTransport::pair().expect("transport pair");
        let adapter = SocketPairAdapter::for_loopback(host_transport);
        let child_task = tokio::spawn(run_fake_child(child_transport, url.clone(), 2, false));

        let _ = adapter.open_url(1, &url).await.expect("open_url succeeds");
        assert_eq!(adapter.subresource_error_count(), 2);

        drop(adapter);
        let pushed_streams = child_task.await.expect("child task joins");
        server.abort();
        assert_eq!(pushed_streams, 2);
    }
}
