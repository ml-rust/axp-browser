//! IPC wire codec and command dispatch helpers for `SocketPairAdapter`.

use axp_browser_ipc::{HostToRenderer, IpcError, RendererToHost, WireIdbOp, WireSubresourceHint};

use crate::adapter::{ActRequest, EngineAdapter, NavigatedState};
use crate::error::HostError;

pub(super) const MAX_DEVTOOLS_JSON_BYTES: usize = 200 * 1024;

pub(crate) struct NavigatedReply {
    pub(crate) state: NavigatedState,
    pub(crate) subresources: Vec<WireSubresourceHint>,
    pub(crate) local_storage_writes: Vec<(String, Option<String>)>,
    pub(crate) idb_ops: Vec<WireIdbOp>,
}

pub(crate) fn nav_to_wire(nav: NavigatedState) -> RendererToHost {
    RendererToHost::Navigated {
        tab_id: nav.tab_id,
        frame_id: nav.frame_id,
        origin_id: nav.origin_id,
        document_epoch: nav.document_epoch,
        url: nav.url,
        subresources: Vec::new(),
        local_storage_writes: Vec::new(),
        outbound_cross_process_messages: Vec::new(),
        idb_ops: Vec::new(),
    }
}

pub(crate) fn expect_navigated(reply: RendererToHost) -> Result<NavigatedReply, HostError> {
    match reply {
        RendererToHost::Navigated {
            tab_id,
            frame_id,
            origin_id,
            document_epoch,
            url,
            subresources,
            local_storage_writes,
            idb_ops,
            ..
        } => Ok(NavigatedReply {
            state: NavigatedState {
                tab_id,
                frame_id,
                origin_id,
                document_epoch,
                url,
            },
            subresources,
            local_storage_writes,
            idb_ops,
        }),
        other => Err(unexpected_or_error(other, "Navigated")),
    }
}

pub(crate) fn unexpected_or_error(reply: RendererToHost, expected: &'static str) -> HostError {
    match reply {
        RendererToHost::Error { code, message } => HostError::RendererError { code, message },
        _ => HostError::UnexpectedReply(expected),
    }
}

pub(crate) fn host_error_to_wire(err: HostError) -> RendererToHost {
    let code = match err {
        HostError::StaleControlGeneration { .. } => 1,
        HostError::UnknownFrame(_) => 2,
        HostError::InvalidPatch(_) => 3,
        _ => 4,
    };
    RendererToHost::Error {
        code,
        message: err.to_string(),
    }
}

pub(crate) type SubresourceWrites = (
    Vec<(String, Option<String>)>,
    Vec<(String, String, Option<String>)>,
    Vec<WireIdbOp>,
);

#[cfg(test)]
pub(crate) type SubresourceAckData = (
    u32,
    Vec<(String, Option<String>)>,
    Vec<(String, String, Option<String>)>,
);

pub(crate) type SubresourceAckDataWithIdb = (
    u32,
    Vec<(String, Option<String>)>,
    Vec<(String, String, Option<String>)>,
    Vec<WireIdbOp>,
);

#[cfg(test)]
pub(crate) fn check_subresource_ack(
    reply: RendererToHost,
    stream_id: u64,
) -> Result<SubresourceAckData, HostError> {
    let (credits, writes, child_writes, _) = check_subresource_ack_with_idb(reply, stream_id)?;
    Ok((credits, writes, child_writes))
}

pub(crate) fn check_subresource_ack_with_idb(
    reply: RendererToHost,
    stream_id: u64,
) -> Result<SubresourceAckDataWithIdb, HostError> {
    match reply {
        RendererToHost::SubresourceAck {
            stream_id: ack_id,
            credits,
            local_storage_writes,
            child_storage_writes,
            idb_ops,
            ..
        } if ack_id == stream_id => {
            Ok((credits, local_storage_writes, child_storage_writes, idb_ops))
        }
        RendererToHost::SubresourceAck {
            stream_id: ack_id, ..
        } => Err(HostError::RendererError {
            code: 4,
            message: format!(
                "subresource ack stream_id mismatch: expected {stream_id}, got {ack_id}"
            ),
        }),
        RendererToHost::SubresourceCancel { stream_id: id } => Err(HostError::RendererError {
            code: 4,
            message: format!("renderer cancelled subresource stream {id}"),
        }),
        other => Err(unexpected_or_error(other, "SubresourceAck")),
    }
}

async fn dispatch_watermark<A: EngineAdapter>(
    adapter: &A,
    frame_id: u64,
) -> Result<RendererToHost, HostError> {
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

async fn dispatch_wait_settled<A: EngineAdapter>(
    adapter: &A,
    frame_id: u64,
    quiet_window_ms: u64,
    max_wait_ms: u64,
) -> Result<RendererToHost, HostError> {
    adapter
        .wait_settled(frame_id, quiet_window_ms, max_wait_ms)
        .await
        .map(|state| RendererToHost::Settled {
            frame_id: state.frame_id,
            document_epoch: state.document_epoch,
            mutation_seq: state.mutation_seq,
            cursor: state.cursor,
            settled: state.settled,
        })
}

async fn dispatch_query_devtools<A: EngineAdapter>(
    adapter: &A,
    frame_id: u64,
) -> Result<RendererToHost, HostError> {
    adapter.query_devtools(frame_id).await.and_then(|snap| {
        let json = serde_json::to_string(&snap)
            .map_err(|err| HostError::Protocol(format!("encode devtools snapshot: {err}")))?;
        if json.len() > MAX_DEVTOOLS_JSON_BYTES {
            return Err(HostError::Protocol(format!(
                "devtools snapshot exceeds {MAX_DEVTOOLS_JSON_BYTES} bytes: {}",
                json.len()
            )));
        }
        Ok(RendererToHost::DevToolsSnapshot { frame_id, json })
    })
}

pub(crate) async fn dispatch_command<A: EngineAdapter>(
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
        HostToRenderer::Watermark { frame_id } => dispatch_watermark(adapter, frame_id).await,
        HostToRenderer::WaitSettled {
            frame_id,
            quiet_window_ms,
            max_wait_ms,
        } => dispatch_wait_settled(adapter, frame_id, quiet_window_ms, max_wait_ms).await,
        HostToRenderer::Observe {
            frame_id: f,
            since_cursor: s,
            max_nodes: m,
        } => adapter
            .observe(f, s, m)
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
        } => {
            dispatch_act(
                adapter,
                ActRequest {
                    frame_id,
                    origin_id,
                    document_epoch,
                    control_generation,
                    slot_index,
                    slot_generation,
                    op,
                },
            )
            .await
        }
        HostToRenderer::InputEvent { frame_id, event } => {
            dispatch_input(adapter, frame_id, event).await
        }
        HostToRenderer::PushControlGeneration { control_generation } => adapter
            .push_control_generation(control_generation)
            .await
            .map(|control_generation| RendererToHost::ControlGenAck { control_generation }),
        HostToRenderer::Capture {
            frame_id: f,
            max_width: w,
            max_height: h,
        } => dispatch_capture(adapter, f, w, h).await,
        HostToRenderer::QueryDevTools { frame_id } => {
            dispatch_query_devtools(adapter, frame_id).await
        }
        HostToRenderer::SetCosmeticRules {
            frame_id,
            selectors,
        } => Ok(RendererToHost::CosmeticRulesAck {
            frame_id,
            rule_count: u32::try_from(selectors.len()).unwrap_or(u32::MAX),
        }),
        HostToRenderer::Close { tab_id } => adapter
            .close(tab_id)
            .await
            .map(|()| RendererToHost::Closed { tab_id }),
        other => dispatch_bench_or_stream(other),
    };

    result.unwrap_or_else(host_error_to_wire)
}

fn dispatch_bench_or_stream(command: HostToRenderer) -> Result<RendererToHost, HostError> {
    match command {
        HostToRenderer::SetBenchMode { enabled } => Ok(RendererToHost::BenchModeAck { enabled }),
        HostToRenderer::TickFrame { frame_id, .. } => Ok(RendererToHost::TickFrameResult {
            frame_id,
            pending_subresources: Vec::new(),
            pending_timers: 0,
            pending_raf: 0,
            mutation_seq: 0,
            next_due_ms: None,
            last_script_error: None,
            navigate_url: None,
            navigate_replace: false,
            cancelled_fetch_ids: Vec::new(),
            cookie_writes: Vec::new(),
            child_storage_writes: Vec::new(),
            outbound_cross_process_messages: Vec::new(),
            realtime_commands: Vec::new(),
            idb_ops: Vec::new(),
        }),
        HostToRenderer::ClickSelector { .. } => Ok(RendererToHost::ClickSelectorResult {
            clicked: false,
            last_script_error: None,
            navigate_url: None,
            navigate_replace: false,
        }),
        HostToRenderer::QuerySelectorText { .. } => Ok(RendererToHost::QuerySelectorTextResult {
            found: false,
            text: None,
        }),
        HostToRenderer::QueryFrameDiagnostics { .. } => {
            Ok(RendererToHost::FrameDiagnosticsResult { frames: Vec::new() })
        }
        _ => Err(HostError::UnexpectedReply("SubresourceStream")),
    }
}

async fn dispatch_act<A: EngineAdapter>(
    adapter: &A,
    req: ActRequest,
) -> Result<RendererToHost, HostError> {
    adapter
        .act(req)
        .await
        .map(|o| RendererToHost::ActionOutcome {
            applied: o.applied,
            mutation_seq: o.mutation_seq,
            detail: o.detail,
            dialogs: o.dialogs,
        })
}

async fn dispatch_input<A: EngineAdapter>(
    adapter: &A,
    frame_id: u64,
    event: axp_browser_ipc::WireInputEvent,
) -> Result<RendererToHost, HostError> {
    adapter.send_input(frame_id, event).await.map(|o| {
        RendererToHost::InputOutcome(axp_browser_ipc::WireInputOutcome {
            applied: o.applied,
            navigate_url: o.navigate_url,
            navigate_replace: o.navigate_replace,
            mutation_seq: o.mutation_seq,
            cursor: o.cursor,
        })
    })
}

async fn dispatch_capture<A: EngineAdapter>(
    adapter: &A,
    frame_id: u64,
    max_width: u32,
    max_height: u32,
) -> Result<RendererToHost, HostError> {
    adapter
        .capture(frame_id, max_width, max_height)
        .await
        .map(|frame| RendererToHost::CaptureFrame {
            width: frame.width,
            height: frame.height,
            rgba: frame.rgba,
            sensitive_rects: frame.sensitive_rects,
            oopif_rects: Vec::new(),
        })
}

pub(crate) fn map_ipc(err: IpcError) -> HostError {
    match err {
        IpcError::TransportClosed => HostError::TransportClosed,
        other => HostError::Ipc(other.to_string()),
    }
}

/// Child-side IPC loop serving `WireRequest` messages via `adapter`.
pub async fn serve_renderer_loop<A: EngineAdapter>(
    mut transport: axp_browser_ipc::FramedTransport,
    adapter: A,
) -> Result<(), HostError> {
    loop {
        let request = match transport.recv_request().await {
            Ok(req) => req,
            Err(IpcError::TransportClosed) => return Ok(()),
            Err(err) => return Err(map_ipc(err)),
        };
        let response = axp_browser_ipc::WireResponse {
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

pub(super) async fn run_mux_reader(
    mut reader: axp_browser_ipc::FramedReader,
    pending: std::sync::Arc<tokio::sync::Mutex<super::adapter::PendingState>>,
) {
    let err = loop {
        match reader.recv_response().await {
            Ok(resp) => {
                if let Some(tx) = pending.lock().await.waiters.remove(&resp.request_id) {
                    let _ = tx.send(Ok(resp.reply));
                }
            }
            Err(err) => break err,
        }
    };
    let is_closed = matches!(err, IpcError::TransportClosed);
    let msg = err.to_string();
    let mut guard = pending.lock().await;
    guard.closed = Some(msg.clone());
    for (_, tx) in guard.waiters.drain() {
        let _ = tx.send(Err(if is_closed {
            HostError::TransportClosed
        } else {
            HostError::Ipc(msg.clone())
        }));
    }
}
