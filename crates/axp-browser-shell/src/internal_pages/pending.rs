//! Authoritative pending-command tracking and off-UI-thread settings write requests.

use std::path::PathBuf;
use std::sync::mpsc::SyncSender;
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

use axp_browser_proto::{BrowserSettings, ShellControlCommand};

use super::actions::InternalHitTarget;

/// Tracks an in-flight authoritative host command awaiting `HostEvent` reconciliation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingCommand {
    /// Monotonic command identifier assigned by the shell control sender.
    pub command_id: u64,
    /// Internal page target that originated the command.
    pub target: InternalHitTarget,
    /// Optional URI expected once the host acknowledges navigation.
    pub expected_uri: Option<String>,
    /// Authoritative host state revision when the command was dispatched.
    pub base_revision: u64,
    /// Monotonic timestamp when the command was queued.
    pub sent_at: Instant,
}

/// Asynchronous settings persistence payload queued to the background `SettingsWriter`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingsWriteRequest {
    /// Profile data directory where `settings.json` resides.
    pub data_dir: PathBuf,
    /// Full settings snapshot to persist atomically off the UI thread.
    pub settings: BrowserSettings,
}

/// Authoritative result of dispatching an internal-page user action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InternalActionOutcome {
    /// Whether the internal page or chrome needs a redraw.
    pub redraw: bool,
    /// Privileged host command to send over `ControlSender`, if host-owned.
    pub command: Option<ShellControlCommand>,
    /// Additional follow-up host commands to send after `command` (e.g. onboarding completion navigate).
    pub extra_commands: Vec<ShellControlCommand>,
    /// In-flight pending tracker for host-owned commands (zero pre-ack shadow mutation).
    pub pending: Option<PendingCommand>,
}

static SETTINGS_WRITER_TX: OnceLock<Mutex<Option<SyncSender<SettingsWriteRequest>>>> =
    OnceLock::new();

/// Install the process-wide off-UI-thread settings-writer channel used by internal pages.
pub fn install_settings_writer(tx: SyncSender<SettingsWriteRequest>) {
    let lock = SETTINGS_WRITER_TX.get_or_init(|| Mutex::new(None));
    if let Ok(mut guard) = lock.lock() {
        *guard = Some(tx);
    }
}

/// Queue a non-blocking [`SettingsWriteRequest`] to `explicit_tx` or the installed writer channel.
pub fn enqueue_settings_write(
    data_dir: &std::path::Path,
    settings: &BrowserSettings,
    explicit_tx: Option<&SyncSender<SettingsWriteRequest>>,
) -> bool {
    let req = SettingsWriteRequest {
        data_dir: data_dir.to_path_buf(),
        settings: settings.clone(),
    };
    if let Some(tx) = explicit_tx {
        return tx.try_send(req).is_ok();
    }
    if let Some(lock) = SETTINGS_WRITER_TX.get()
        && let Ok(guard) = lock.lock()
        && let Some(tx) = guard.as_ref()
    {
        return tx.try_send(req).is_ok();
    }
    false
}
