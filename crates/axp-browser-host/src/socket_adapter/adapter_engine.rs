//! `EngineAdapter` trait implementation for [`SocketPairAdapter`].

use axp_browser_ipc::{HostToRenderer, RendererToHost, WireNodeRef, WireObservation};

use super::adapter::SocketPairAdapter;
use super::net_bridge::{execute_host_post, require_network_client};
use super::wire_codec::unexpected_or_error;
use crate::adapter::{
    ActRequest, ActionResult, CaptureResult, EngineAdapter, NavigatedState, SettledState,
    WatermarkState,
};
use crate::error::HostError;

impl EngineAdapter for SocketPairAdapter {
    async fn open_url(&self, tab_id: u64, url: &str) -> Result<NavigatedState, HostError> {
        let (effective_url, html) = self.fetch_html_for_url(url).await?;
        let local_storage_seed = self.load_local_storage_seed(&effective_url);
        let idb_seed = self.load_idb_seed(&effective_url);
        let reply = self
            .call(HostToRenderer::OpenUrl {
                tab_id,
                url: effective_url,
                html,
                local_storage_seed,
                idb_seed,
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
        let (effective_url, html) = self.fetch_html_for_url(url).await?;
        let local_storage_seed = self.load_local_storage_seed(&effective_url);
        let idb_seed = self.load_idb_seed(&effective_url);
        let reply = self
            .call(HostToRenderer::Navigate {
                tab_id,
                frame_id,
                url: effective_url,
                html,
                local_storage_seed,
                idb_seed,
            })
            .await?;
        self.finish_navigation(reply).await
    }

    async fn navigate_cancellable_in_profile(
        &self,
        tab_id: u64,
        frame_id: u64,
        _profile_id: &str,
        url: &str,
        cancel: tokio::sync::watch::Receiver<bool>,
    ) -> Result<Option<NavigatedState>, HostError> {
        self.navigate_cancellable_impl(tab_id, frame_id, url, cancel)
            .await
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

    async fn wait_settled(
        &self,
        frame_id: u64,
        quiet_window_ms: u64,
        max_wait_ms: u64,
    ) -> Result<SettledState, HostError> {
        self.wait_settled_rpc(frame_id, quiet_window_ms, max_wait_ms)
            .await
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
                self.validate_and_cache_observation(frame_id, obs, max_nodes)
                    .await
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
                dialogs,
            } => Ok(ActionResult {
                applied,
                mutation_seq,
                detail,
                dialogs,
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
                    &self.profile_id,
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
                mut rgba,
                sensitive_rects,
                oopif_rects,
            } => {
                if !oopif_rects.is_empty()
                    && let Some(bridge) = self.oopif_bridge.as_ref()
                {
                    for rect in oopif_rects {
                        if let Ok(Some(child)) = bridge
                            .capture_child(rect.child_frame_id, rect.width, rect.height)
                            .await
                        {
                            super::oopif::blit_rgba_rect(
                                &mut rgba,
                                width,
                                height,
                                rect.x,
                                rect.y,
                                &child.rgba,
                                child.width,
                                child.height,
                            );
                        }
                    }
                }
                Ok(CaptureResult {
                    width,
                    height,
                    rgba,
                    sensitive_rects,
                })
            }
            other => Err(unexpected_or_error(other, "CaptureFrame")),
        }
    }

    async fn send_input(
        &self,
        frame_id: u64,
        event: axp_browser_ipc::WireInputEvent,
    ) -> Result<crate::adapter::InputResult, HostError> {
        self.send_input_rpc(frame_id, event).await
    }
    async fn query_devtools(
        &self,
        frame_id: u64,
    ) -> Result<axp_browser_proto::DevToolsSnapshot, HostError> {
        self.query_devtools_rpc(frame_id).await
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
    async fn tick_frame(
        &self,
        frame_id: u64,
        advance_ms: u64,
        run_raf: bool,
    ) -> Result<crate::adapter::FrameTickResult, HostError> {
        self.tick_frame_adapter_result(frame_id, advance_ms, run_raf)
            .await
    }
    async fn fetch_and_push_subresources(
        &self,
        frame_id: u64,
        hints: Vec<axp_browser_ipc::WireSubresourceHint>,
    ) -> Result<u64, HostError> {
        self.fetch_and_push_subresources_batch(frame_id, hints)
            .await
    }
    async fn drain_frame_subresources(
        &self,
        frame_id: u64,
        initial_hints: Vec<axp_browser_ipc::WireSubresourceHint>,
    ) -> Result<(u64, Option<(String, bool)>), HostError> {
        self.drain_subresources_or_nav(frame_id, initial_hints)
            .await
    }
    async fn cancel_fetches(&self, frame_id: u64, request_ids: &[u64]) {
        self.cancel_fetches_sync(frame_id, request_ids);
    }
    async fn cancel_all_fetches(&self, frame_id: u64) {
        self.cancel_all_fetches_sync(frame_id);
    }
    async fn send_realtime_event(
        &self,
        frame_id: u64,
        event: axp_browser_ipc::WireRealtimeEvent,
    ) -> Result<(), HostError> {
        self.send_realtime_event(frame_id, event).await
    }
}
