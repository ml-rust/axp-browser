//! Authoritative window lifecycle commands (`list_windows`, `create_window`,
//! `focus_window`, `resize_window`, `close_window`).

use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::adapter::EngineAdapter;
use crate::commands::envelope::{ActorContext, BrowserCommandService, ExecOptions};
use crate::commands::idempotency::CommandIdempotencyStore;
use crate::error::HostError;
use crate::server::state_provider::UI_URI;
use crate::server::ui_state::{DEFAULT_UI_HEIGHT, DEFAULT_UI_WIDTH};

/// Default window identifier created when a host server initializes.
pub const DEFAULT_WINDOW_ID: u64 = 1;

const MAX_WINDOW_DIM: u32 = 16_384;

/// Authoritative record describing a browser window.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowRecord {
    /// Host-assigned window identifier.
    pub window_id: u64,
    /// Human-readable window title.
    pub title: String,
    /// Logical viewport width in pixels.
    pub width: u32,
    /// Logical viewport height in pixels.
    pub height: u32,
    /// Whether this window currently holds focus.
    pub focused: bool,
    /// Active tab identifier in this window, if any.
    pub active_tab_id: Option<u64>,
    /// Number of open tabs belonging to this window.
    pub tab_count: usize,
    /// Authoritative host state revision when this snapshot was produced.
    pub revision: u64,
}

impl WindowRecord {
    /// Construct the default initial window record (`window_id = 1`).
    #[must_use]
    pub fn default_primary() -> Self {
        Self {
            window_id: DEFAULT_WINDOW_ID,
            title: "AXP Browser".to_owned(),
            width: DEFAULT_UI_WIDTH,
            height: DEFAULT_UI_HEIGHT,
            focused: true,
            active_tab_id: None,
            tab_count: 0,
            revision: 1,
        }
    }
}

/// Authoritative outcome returned by [`BrowserCommandService::close_window`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CloseWindowResult {
    /// Closed (or previewed) window identifier.
    pub window_id: u64,
    /// Whether the window was actually closed (`false` on `dry_run`).
    pub closed: bool,
    /// Tab identifiers closed as part of tearing down this window.
    pub closed_tab_ids: Vec<u64>,
    /// Authoritative host state revision after the command (or current on `dry_run`).
    pub revision: u64,
    /// Whether this result is a non-mutating `dry_run` preview.
    pub dry_run: bool,
}

fn validate_window_dims(width: u32, height: u32) -> Result<(), HostError> {
    if width == 0 || width > MAX_WINDOW_DIM || height == 0 || height > MAX_WINDOW_DIM {
        return Err(HostError::InvalidParams(format!(
            "window dimensions {width}x{height} out of range 1..={MAX_WINDOW_DIM}"
        )));
    }
    Ok(())
}

impl<'a, A: EngineAdapter + 'static> BrowserCommandService<'a, A> {
    /// List all open windows ordered by `window_id` with live tab counts and active tabs.
    #[must_use]
    pub async fn list_windows(&self) -> Vec<WindowRecord> {
        let revision = self.state.revision();
        let tab_counts = {
            let tabs = self.state.tabs.lock().await;
            let mut counts = std::collections::HashMap::<u64, usize>::new();
            for tab in tabs.values() {
                *counts.entry(tab.window_id).or_insert(0) += 1;
            }
            counts
        };
        let active_map = self
            .state
            .active_tab_by_window
            .lock()
            .map(|guard| guard.clone())
            .unwrap_or_default();
        let Ok(windows) = self.state.windows_mutex().lock() else {
            return Vec::new();
        };
        let mut out: Vec<WindowRecord> = windows
            .values()
            .map(|win| {
                let mut record = win.clone();
                record.active_tab_id = active_map.get(&win.window_id).copied();
                record.tab_count = tab_counts.get(&win.window_id).copied().unwrap_or(0);
                record.revision = revision;
                record
            })
            .collect();
        out.sort_by_key(|w| w.window_id);
        out
    }

    /// Create and focus a new browser window.
    pub async fn create_window(
        &self,
        _actor: &ActorContext,
        title: Option<&str>,
        width: Option<u32>,
        height: Option<u32>,
        opts: &ExecOptions,
    ) -> Result<WindowRecord, HostError> {
        self.check_expected_revision(opts)?;
        let width = width.unwrap_or(DEFAULT_UI_WIDTH);
        let height = height.unwrap_or(DEFAULT_UI_HEIGHT);
        validate_window_dims(width, height)?;
        let title_owned = title
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("AXP Browser")
            .to_owned();
        let digest = CommandIdempotencyStore::canonical_request_digest(
            "windows.create",
            &json!({ "title": title_owned, "width": width, "height": height }),
        );
        if let Some(replayed) = self.lookup_idempotency::<WindowRecord>(opts, &digest)? {
            return Ok(replayed);
        }
        if opts.dry_run {
            return Ok(WindowRecord {
                window_id: 0,
                title: title_owned,
                width,
                height,
                focused: true,
                active_tab_id: None,
                tab_count: 0,
                revision: self.state.revision(),
            });
        }
        let window_id = self.state.alloc_window_id();
        let revision = self.state.next_rev();
        let record = WindowRecord {
            window_id,
            title: title_owned,
            width,
            height,
            focused: true,
            active_tab_id: None,
            tab_count: 0,
            revision,
        };
        {
            let mut windows = self
                .state
                .windows_mutex()
                .lock()
                .map_err(|_| HostError::Server("windows mutex poisoned".to_owned()))?;
            for win in windows.values_mut() {
                win.focused = false;
            }
            windows.insert(window_id, record.clone());
        }
        self.state.with_ui_state(|ui| {
            ui.set_measured_viewport(width, height, ui.is_attached());
        })?;
        self.state.notify_state_changed(UI_URI, revision);
        self.state
            .notify_state_changed("state://browser/windows", revision);
        self.record_idempotency(opts, digest, &record)?;
        Ok(record)
    }

    /// Focus an existing window and synchronize the host viewport to its dimensions.
    pub async fn focus_window(
        &self,
        _actor: &ActorContext,
        window_id: u64,
        opts: &ExecOptions,
    ) -> Result<WindowRecord, HostError> {
        self.check_expected_revision(opts)?;
        let digest = CommandIdempotencyStore::canonical_request_digest(
            "windows.focus",
            &json!({ "window_id": window_id }),
        );
        if let Some(replayed) = self.lookup_idempotency::<WindowRecord>(opts, &digest)? {
            return Ok(replayed);
        }
        if opts.dry_run {
            let windows = self
                .state
                .windows_mutex()
                .lock()
                .map_err(|_| HostError::Server("windows mutex poisoned".to_owned()))?;
            let mut record = windows
                .get(&window_id)
                .cloned()
                .ok_or_else(|| HostError::InvalidParams(format!("unknown window {window_id}")))?;
            record.focused = true;
            record.revision = self.state.revision();
            return Ok(record);
        }
        let mut record = {
            let mut windows = self
                .state
                .windows_mutex()
                .lock()
                .map_err(|_| HostError::Server("windows mutex poisoned".to_owned()))?;
            if !windows.contains_key(&window_id) {
                return Err(HostError::InvalidParams(format!(
                    "unknown window {window_id}"
                )));
            }
            for win in windows.values_mut() {
                win.focused = win.window_id == window_id;
            }
            let Some(win) = windows.get(&window_id).cloned() else {
                return Err(HostError::InvalidParams(format!(
                    "unknown window {window_id}"
                )));
            };
            win
        };
        let revision = self.state.next_rev();
        record.revision = revision;
        record.active_tab_id = self.state.active_tab_id(window_id);
        record.tab_count = self
            .state
            .tabs
            .lock()
            .await
            .values()
            .filter(|tab| tab.window_id == window_id)
            .count();
        self.state.with_ui_state(|ui| {
            ui.set_measured_viewport(record.width, record.height, ui.is_attached());
        })?;
        self.state.notify_state_changed(UI_URI, revision);
        self.state
            .notify_state_changed("state://browser/windows", revision);
        self.record_idempotency(opts, digest, &record)?;
        Ok(record)
    }

    /// Resize a window; updates `HostUiState`'s measured viewport when that window is focused.
    pub async fn resize_window(
        &self,
        _actor: &ActorContext,
        window_id: u64,
        width: u32,
        height: u32,
        opts: &ExecOptions,
    ) -> Result<WindowRecord, HostError> {
        self.check_expected_revision(opts)?;
        validate_window_dims(width, height)?;
        let digest = CommandIdempotencyStore::canonical_request_digest(
            "windows.resize",
            &json!({ "window_id": window_id, "width": width, "height": height }),
        );
        if let Some(replayed) = self.lookup_idempotency::<WindowRecord>(opts, &digest)? {
            return Ok(replayed);
        }
        if opts.dry_run {
            let windows = self
                .state
                .windows_mutex()
                .lock()
                .map_err(|_| HostError::Server("windows mutex poisoned".to_owned()))?;
            let mut record = windows
                .get(&window_id)
                .cloned()
                .ok_or_else(|| HostError::InvalidParams(format!("unknown window {window_id}")))?;
            record.width = width;
            record.height = height;
            record.revision = self.state.revision();
            return Ok(record);
        }
        let mut record = {
            let mut windows = self
                .state
                .windows_mutex()
                .lock()
                .map_err(|_| HostError::Server("windows mutex poisoned".to_owned()))?;
            let win = windows
                .get_mut(&window_id)
                .ok_or_else(|| HostError::InvalidParams(format!("unknown window {window_id}")))?;
            win.width = width;
            win.height = height;
            win.clone()
        };
        let revision = self.state.next_rev();
        record.revision = revision;
        record.active_tab_id = self.state.active_tab_id(window_id);
        record.tab_count = self
            .state
            .tabs
            .lock()
            .await
            .values()
            .filter(|tab| tab.window_id == window_id)
            .count();
        if record.focused {
            self.state.with_ui_state(|ui| {
                ui.set_measured_viewport(width, height, ui.is_attached());
            })?;
        }
        self.state.notify_state_changed(UI_URI, revision);
        self.state
            .notify_state_changed("state://browser/windows", revision);
        self.record_idempotency(opts, digest, &record)?;
        Ok(record)
    }

    /// Close a window and all live engine tabs belonging to it.
    pub async fn close_window(
        &self,
        actor: &ActorContext,
        window_id: u64,
        opts: &ExecOptions,
    ) -> Result<CloseWindowResult, HostError> {
        self.check_expected_revision(opts)?;
        let digest = CommandIdempotencyStore::canonical_request_digest(
            "windows.close",
            &json!({ "window_id": window_id }),
        );
        if let Some(replayed) = self.lookup_idempotency::<CloseWindowResult>(opts, &digest)? {
            return Ok(replayed);
        }
        let exists = self
            .state
            .windows_mutex()
            .lock()
            .map_err(|_| HostError::Server("windows mutex poisoned".to_owned()))?
            .contains_key(&window_id);
        if !exists {
            return Err(HostError::InvalidParams(format!(
                "unknown window {window_id}"
            )));
        }
        let mut tab_ids: Vec<u64> = self
            .state
            .tabs
            .lock()
            .await
            .values()
            .filter(|tab| tab.window_id == window_id)
            .map(|tab| tab.tab_id)
            .collect();
        tab_ids.sort_unstable();
        if opts.dry_run {
            return Ok(CloseWindowResult {
                window_id,
                closed: false,
                closed_tab_ids: tab_ids,
                revision: self.state.revision(),
                dry_run: true,
            });
        }
        let mut closed_tab_ids = Vec::with_capacity(tab_ids.len());
        for tab_id in tab_ids {
            let close_out = self
                .close_tab(actor, tab_id, &ExecOptions::default())
                .await?;
            if close_out.closed {
                closed_tab_ids.push(tab_id);
            }
        }
        let next_focused_dims = {
            let mut windows = self
                .state
                .windows_mutex()
                .lock()
                .map_err(|_| HostError::Server("windows mutex poisoned".to_owned()))?;
            let was_focused = windows.remove(&window_id).is_some_and(|w| w.focused);
            if was_focused && let Some(&next_id) = windows.keys().min() {
                if let Some(next_win) = windows.get_mut(&next_id) {
                    next_win.focused = true;
                    Some((next_win.width, next_win.height))
                } else {
                    None
                }
            } else {
                None
            }
        };
        if let Some((w, h)) = next_focused_dims {
            self.state.with_ui_state(|ui| {
                ui.set_measured_viewport(w, h, ui.is_attached());
            })?;
        }
        let revision = self.state.next_rev();
        self.state.notify_state_changed(UI_URI, revision);
        self.state
            .notify_state_changed("state://browser/windows", revision);
        let result = CloseWindowResult {
            window_id,
            closed: true,
            closed_tab_ids,
            revision,
            dry_run: false,
        };
        self.record_idempotency(opts, digest, &result)?;
        Ok(result)
    }
}
