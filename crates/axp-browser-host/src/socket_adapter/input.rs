//! Interactive user input RPC helpers for `SocketPairAdapter`.

use axp_browser_ipc::{HostToRenderer, RendererToHost, WireInputEvent};

use super::adapter::SocketPairAdapter;
use super::wire_codec::unexpected_or_error;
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
                mutation_seq: outcome.mutation_seq,
                cursor: outcome.cursor,
            }),
            other => Err(unexpected_or_error(other, "InputOutcome")),
        }
    }
}
