//! Interactive user input RPC helpers for `SocketPairAdapter`.

use axp_browser_ipc::{HostToRenderer, RendererToHost, WireInputEvent};
use axp_browser_proto::DevToolsSnapshot;

use super::adapter::SocketPairAdapter;
use super::wire_codec::{MAX_DEVTOOLS_JSON_BYTES, unexpected_or_error};
use crate::adapter::InputResult;
use crate::error::HostError;

impl SocketPairAdapter {
    pub(super) async fn send_input_rpc(
        &self,
        frame_id: u64,
        event: WireInputEvent,
    ) -> Result<InputResult, HostError> {
        if let Some(bridge) = self.oopif_bridge.as_ref()
            && let Some((px, py)) = pointer_coords(&event)
            && let Ok(rects) = self.query_oopif_rects(frame_id).await
            && let Some(hit) = rects.into_iter().rev().find(|r| {
                px >= r.x
                    && py >= r.y
                    && px < r.x.saturating_add(r.width)
                    && py < r.y.saturating_add(r.height)
            })
        {
            let translated = translate_pointer(&event, hit.x, hit.y);
            if let Ok(Some(outcome)) = bridge
                .send_input_to_child(hit.child_frame_id, translated)
                .await
            {
                return Ok(outcome);
            }
        }
        self.send_input_single_process(frame_id, event).await
    }

    pub(super) async fn query_devtools_rpc(
        &self,
        frame_id: u64,
    ) -> Result<DevToolsSnapshot, HostError> {
        match self
            .call(HostToRenderer::QueryDevTools { frame_id })
            .await?
        {
            RendererToHost::DevToolsSnapshot { json, .. } => {
                if json.len() > MAX_DEVTOOLS_JSON_BYTES {
                    return Err(HostError::Protocol(format!(
                        "devtools snapshot exceeds {MAX_DEVTOOLS_JSON_BYTES} bytes: {}",
                        json.len()
                    )));
                }
                serde_json::from_str(&json)
                    .map_err(|err| HostError::Protocol(format!("invalid devtools snapshot: {err}")))
            }
            other => Err(unexpected_or_error(other, "DevToolsSnapshot")),
        }
    }

    /// Push author-unmodifiable cosmetic ad-blocking CSS selectors to the renderer.
    pub async fn set_cosmetic_rules(
        &self,
        frame_id: u64,
        selectors: Vec<String>,
    ) -> Result<u32, HostError> {
        match self
            .call(HostToRenderer::SetCosmeticRules {
                frame_id,
                selectors,
            })
            .await?
        {
            RendererToHost::CosmeticRulesAck { rule_count, .. } => Ok(rule_count),
            other => Err(unexpected_or_error(other, "CosmeticRulesAck")),
        }
    }
}

fn pointer_coords(event: &WireInputEvent) -> Option<(u32, u32)> {
    match *event {
        WireInputEvent::PointerDown { x, y, .. }
        | WireInputEvent::PointerUp { x, y, .. }
        | WireInputEvent::PointerMove { x, y } => Some((x, y)),
        WireInputEvent::KeyDown { .. }
        | WireInputEvent::TextInput { .. }
        | WireInputEvent::Wheel { .. } => None,
    }
}

fn translate_pointer(event: &WireInputEvent, origin_x: u32, origin_y: u32) -> WireInputEvent {
    match event.clone() {
        WireInputEvent::PointerDown { x, y, button } => WireInputEvent::PointerDown {
            x: x.saturating_sub(origin_x),
            y: y.saturating_sub(origin_y),
            button,
        },
        WireInputEvent::PointerUp { x, y, button } => WireInputEvent::PointerUp {
            x: x.saturating_sub(origin_x),
            y: y.saturating_sub(origin_y),
            button,
        },
        WireInputEvent::PointerMove { x, y } => WireInputEvent::PointerMove {
            x: x.saturating_sub(origin_x),
            y: y.saturating_sub(origin_y),
        },
        other => other,
    }
}
