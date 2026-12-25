//! Autoplay, geolocation, and epoch-reset methods for [`super::actor::JsRealmActor`].

use std::sync::mpsc;

use super::actor::{JsRealmActor, LOCAL_REALMS, RealmCommand, WorkerMessage};
use super::realm::FrameJsRealm;

impl JsRealmActor {
    /// Record a transient user activation timestamp in the realm's autoplay state.
    pub(crate) fn record_user_activation(&mut self, now_ms: u64) {
        if !self.use_thread_local && self.tx.is_none() {
            return;
        }
        let _ = self.send_or_run(RealmCommand::RecordUserActivation { now_ms });
    }

    /// Set or replace the autoplay permission override for `origin` in the realm.
    pub(crate) fn set_autoplay_override(
        &mut self,
        origin: String,
        decision: axp_browser_proto::PermissionDecision,
    ) {
        if !self.use_thread_local && self.tx.is_none() {
            return;
        }
        let _ = self.send_or_run(RealmCommand::SetAutoplayOverride { origin, decision });
    }

    pub(super) fn has_realm(&self) -> bool {
        self.use_thread_local || self.tx.is_some()
    }

    /// Resolve a pending geolocation callback in the realm with a host IPC result.
    pub(crate) fn resolve_geolocation(
        &mut self,
        request_id: u64,
        result: axp_browser_ipc::WireGeolocationResult,
    ) {
        if !self.has_realm() {
            return;
        }
        let _ = self.send_or_run(RealmCommand::ResolveGeolocation { request_id, result });
    }

    /// Reset the realm context for `new_epoch`, clearing all globals and listeners.
    pub(crate) fn reset_epoch(&mut self, new_epoch: u64) {
        self.epoch = new_epoch;
        if self.use_thread_local {
            let actor_id = self.actor_id;
            LOCAL_REALMS.with(|realms| {
                if let Ok(mut map) = realms.try_borrow_mut() {
                    map.insert(actor_id, FrameJsRealm::new(new_epoch));
                }
            });
            return;
        }
        if let Some(tx) = self.tx.as_ref() {
            let (reply_tx, reply_rx) = mpsc::sync_channel(1);
            if tx
                .send(WorkerMessage {
                    cmd: RealmCommand::ResetEpoch { new_epoch },
                    reply: reply_tx,
                })
                .is_ok()
            {
                let _ = reply_rx.recv();
            }
        }
    }
}
