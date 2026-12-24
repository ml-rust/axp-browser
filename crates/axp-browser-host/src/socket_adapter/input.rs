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
