//! Authoritative input dispatch routed through per-tab [`crate::control::ControlArbiter`].

use axp_browser_ipc::WireInputEvent;

use crate::adapter::{EngineAdapter, InputResult};
use crate::commands::envelope::{ActorContext, BrowserCommandService, ExecOptions};
use crate::error::HostError;

fn is_real_user_input(event: &WireInputEvent) -> bool {
    matches!(
        event,
        WireInputEvent::PointerUp { .. }
            | WireInputEvent::KeyDown { .. }
            | WireInputEvent::TextInput { .. }
    )
}

impl<A: EngineAdapter + 'static> BrowserCommandService<'_, A> {
    /// Forward an input event to `tab_id` under `actor`'s own control permissions without
    /// synchronously executing any resulting `navigate_url` (callers in non-blocking loops
    /// spawn the navigation asynchronously).
    pub async fn send_input_no_nav(
        &self,
        actor: &ActorContext,
        tab_id: u64,
        event: WireInputEvent,
    ) -> Result<InputResult, HostError> {
        let tab = self.state.get_tab(tab_id).await?;
        match actor {
            ActorContext::Human => {
                let control_generation = self
                    .state
                    .mutate_tab(tab_id, |t| {
                        let generation = t.arbiter.request_human_control();
                        t.arbiter.finish_takeover();
                        generation
                    })
                    .await?;
                let _ = self
                    .state
                    .adapter()
                    .push_control_generation(control_generation)
                    .await;
            }
            ActorContext::Agent { .. } => {
                self.check_actor_control(actor, &tab)?;
            }
            ActorContext::System => {}
        }
        if is_real_user_input(&event)
            && let Ok(mut history) = self.state.tab_history.lock()
        {
            history.reset_script_redirects(tab_id);
        }
        let outcome = self
            .state
            .adapter()
            .send_input(tab.root_frame_id, event)
            .await?;
        if outcome.applied {
            self.state
                .update_tab_watermark(
                    tab_id,
                    tab.document_epoch,
                    outcome.mutation_seq,
                    Some(outcome.cursor),
                )
                .await;
        }
        Ok(outcome)
    }

    /// Forward an input event to `tab_id` under `actor`'s own control and navigation permissions.
    ///
    /// Human input acquires control priority via [`crate::control::ControlArbiter`]; agent input
    /// checks the agent's existing control lease without escalating to human privileges.
    /// Real user clicks/keypresses reset the tab's consecutive script-redirect counter.
    /// When the input triggers a link, form, or script navigation (`outcome.navigate_url`),
    /// executes `navigate` or `navigate_replace` under `actor`.
    pub async fn send_input(
        &self,
        actor: &ActorContext,
        tab_id: u64,
        event: WireInputEvent,
        opts: &ExecOptions,
    ) -> Result<InputResult, HostError> {
        let outcome = self.send_input_no_nav(actor, tab_id, event).await?;
        if let Some(ref target_url) = outcome.navigate_url {
            if outcome.navigate_replace {
                let _ = Box::pin(self.navigate_replace(actor, tab_id, target_url, opts)).await?;
            } else {
                let _ = Box::pin(self.navigate(actor, tab_id, target_url, opts)).await?;
            }
        }
        Ok(outcome)
    }

    /// Forward a human-originated input event to `tab_id`, preempting any active agent lease.
    pub async fn send_human_input(
        &self,
        tab_id: u64,
        event: WireInputEvent,
    ) -> Result<InputResult, HostError> {
        self.send_input(&ActorContext::Human, tab_id, event, &ExecOptions::default())
            .await
    }
}
