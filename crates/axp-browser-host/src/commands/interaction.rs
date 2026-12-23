//! Authoritative human input dispatch routed through per-tab [`crate::control::ControlArbiter`].

use axp_browser_ipc::WireInputEvent;

use crate::adapter::{EngineAdapter, InputResult};
use crate::commands::envelope::BrowserCommandService;
use crate::error::HostError;

impl<A: EngineAdapter + 'static> BrowserCommandService<'_, A> {
    /// Forward a human-originated input event to `tab_id`, preempting any active agent lease.
    ///
    /// Acquires human control priority via the tab's [`crate::control::ControlArbiter`] before
    /// dispatching `event` to the tab's root frame through the engine adapter. When the adapter
    /// reports `outcome.applied`, updates the tab watermark, bumps the host revision, and
    /// notifies `state://browser/tabs` and `state://host/presence`.
    pub async fn send_human_input(
        &self,
        tab_id: u64,
        event: WireInputEvent,
    ) -> Result<InputResult, HostError> {
        let snap = self
            .state
            .get_snapshot(tab_id)
            .ok_or(HostError::UnknownTab(tab_id))?;
        let control_generation = self
            .state
            .mutate_tab(tab_id, |tab| {
                let generation = tab.arbiter.request_human_control();
                tab.arbiter.finish_takeover();
                generation
            })
            .await?;
        let _ = self
            .state
            .adapter()
            .push_control_generation(control_generation)
            .await;
        let outcome = self
            .state
            .adapter()
            .send_input(snap.root_frame_id, event)
            .await?;
        if outcome.applied {
            self.state
                .update_tab_watermark(
                    tab_id,
                    snap.document_epoch,
                    outcome.mutation_seq,
                    Some(outcome.cursor),
                )
                .await;
        }
        Ok(outcome)
    }
}
