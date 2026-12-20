//! Atomic `0o600` crash session restore journal for `ShellState`.

use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

use crate::error::ShellError;
use crate::model::{ShellState, TabItem, Workspace};

const JOURNAL_SCHEMA_VERSION: u32 = 1;
const JOURNAL_TEMP_PREFIX: &str = ".session-journal.tmp.";
const MAX_JOURNAL_BYTES: u64 = 4 * 1024 * 1024;
const MAX_SCROLL_OFFSET: f32 = 1_000_000.0;
static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Persisted tab entry inside a [`JournalWorkspace`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JournalTab {
    /// Tab title at snapshot time.
    pub title: String,
    /// Tab URL at snapshot time.
    pub url: String,
    /// Whether the tab was pinned.
    pub is_pinned: bool,
    /// Horizontal scroll offset in CSS pixels.
    pub scroll_x: f32,
    /// Vertical scroll offset in CSS pixels.
    pub scroll_y: f32,
}

/// Persisted workspace entry inside a [`JournalSnapshot`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JournalWorkspace {
    /// Workspace identifier.
    pub id: String,
    /// Workspace display name.
    pub name: String,
    /// Tabs in workspace order.
    pub tabs: Vec<JournalTab>,
    /// Index of the active tab inside `tabs`.
    pub active_tab_index: Option<usize>,
}

/// Versioned snapshot of open workspaces, tabs, and scroll offsets.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JournalSnapshot {
    /// Schema version (must match `1`).
    pub version: u32,
    /// Active profile identifier.
    pub active_profile_id: String,
    /// Active workspace identifier.
    pub active_workspace_id: String,
    /// Saved workspaces in order.
    pub workspaces: Vec<JournalWorkspace>,
}

/// Atomic `0o600` disk-backed session journal with corrupt-file resilience.
#[derive(Debug, Clone)]
pub struct SessionJournal {
    path: PathBuf,
}

impl SessionJournal {
    /// Create a journal bound to `path`.
    #[must_use]
    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }

    /// Return the underlying journal file path.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Capture a [`JournalSnapshot`] from the active profile in `state`.
    #[must_use]
    pub fn snapshot_from_state(state: &ShellState) -> JournalSnapshot {
        let mut workspaces = Vec::new();
        let mut active_workspace_id = String::new();
        if let Some(profile) = state.active_profile() {
            active_workspace_id = profile.active_workspace_id.clone();
            for ws in &profile.workspaces {
                let active_tab_index = ws
                    .active_tab_id
                    .and_then(|active_id| ws.tabs.iter().position(|t| t.tab_id == active_id));
                let tabs = ws
                    .tabs
                    .iter()
                    .map(|t| {
                        let (scroll_x, scroll_y) = state
                            .scroll_offsets
                            .get(&t.tab_id)
                            .copied()
                            .unwrap_or((0.0, 0.0));
                        JournalTab {
                            title: t.title.clone(),
                            url: t.url.clone(),
                            is_pinned: t.is_pinned,
                            scroll_x,
                            scroll_y,
                        }
                    })
                    .collect();
                workspaces.push(JournalWorkspace {
                    id: ws.id.clone(),
                    name: ws.name.clone(),
                    tabs,
                    active_tab_index,
                });
            }
        }
        JournalSnapshot {
            version: JOURNAL_SCHEMA_VERSION,
            active_profile_id: state.active_profile_id.clone(),
            active_workspace_id,
            workspaces,
        }
    }

    /// Atomically write `snapshot` to disk with `0o600` permissions (Unix).
    pub fn save_snapshot(&self, snapshot: &JournalSnapshot) -> Result<(), ShellError> {
        let parent = self
            .path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        if !check_not_symlink(parent)? {
            fs::create_dir_all(parent)
                .map_err(|err| ShellError::InvalidState(format!("create journal dir: {err}")))?;
        }
        let _ = check_not_symlink(&self.path)?;

        let payload = serde_json::to_vec_pretty(snapshot).map_err(|err| {
            ShellError::Serialization(format!("serialize session journal: {err}"))
        })?;
        let seq = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let temp_path = parent.join(format!("{JOURNAL_TEMP_PREFIX}{}.{seq}", std::process::id()));

        if let Err(err) = write_temp_secure(&temp_path, &payload) {
            let _ = fs::remove_file(&temp_path);
            return Err(err);
        }
        if let Err(err) = fs::rename(&temp_path, &self.path) {
            let _ = fs::remove_file(&temp_path);
            return Err(ShellError::InvalidState(format!(
                "rename session journal: {err}"
            )));
        }
        Ok(())
    }

    /// Convenience helper capturing and saving `state` directly.
    pub fn save_state(&self, state: &ShellState) -> Result<(), ShellError> {
        let snapshot = Self::snapshot_from_state(state);
        self.save_snapshot(&snapshot)
    }

    /// Load a [`JournalSnapshot`] from disk, returning `None` if missing,
    /// unreadable, corrupt JSON, or an unsupported schema version.
    #[must_use]
    pub fn load_resilient(&self) -> Option<JournalSnapshot> {
        match check_not_symlink(&self.path) {
            Ok(true) => {}
            _ => return None,
        }
        let file = fs::File::open(&self.path).ok()?;
        let meta = file.metadata().ok()?;
        if !meta.is_file() || meta.len() > MAX_JOURNAL_BYTES {
            return None;
        }
        let mut bytes = Vec::new();
        file.take(MAX_JOURNAL_BYTES.saturating_add(1))
            .read_to_end(&mut bytes)
            .ok()?;
        if (bytes.len() as u64) > MAX_JOURNAL_BYTES {
            return None;
        }
        let snapshot: JournalSnapshot = serde_json::from_slice(&bytes).ok()?;
        if snapshot.version != JOURNAL_SCHEMA_VERSION || snapshot.workspaces.is_empty() {
            return None;
        }
        Some(snapshot)
    }

    /// Restore `snapshot` into `state`, replacing the active profile's workspaces
    /// and scroll offsets while preserving valid non-empty invariants.
    pub fn restore_into_state(snapshot: &JournalSnapshot, state: &mut ShellState) {
        if snapshot.version != JOURNAL_SCHEMA_VERSION || snapshot.workspaces.is_empty() {
            return;
        }
        let mut next_tab_id = 1u64;
        let mut restored_workspaces = Vec::with_capacity(snapshot.workspaces.len());
        state.scroll_offsets.clear();

        for jws in &snapshot.workspaces {
            let mut tabs = Vec::with_capacity(jws.tabs.len());
            for jtab in &jws.tabs {
                let tab_id = next_tab_id;
                next_tab_id = next_tab_id.saturating_add(1);
                let tls_secure = jtab.url.starts_with("https://");
                tabs.push(TabItem {
                    tab_id,
                    title: jtab.title.clone(),
                    url: jtab.url.clone(),
                    is_pinned: jtab.is_pinned,
                    tls_secure,
                    agent_active: false,
                });
                let sx = if jtab.scroll_x.is_finite() {
                    jtab.scroll_x.clamp(0.0, MAX_SCROLL_OFFSET)
                } else {
                    0.0
                };
                let sy = if jtab.scroll_y.is_finite() {
                    jtab.scroll_y.clamp(0.0, MAX_SCROLL_OFFSET)
                } else {
                    0.0
                };
                if sx > 0.0 || sy > 0.0 {
                    state.scroll_offsets.insert(tab_id, (sx, sy));
                }
            }
            let active_tab_id = jws
                .active_tab_index
                .and_then(|idx| tabs.get(idx))
                .or_else(|| tabs.first())
                .map(|t| t.tab_id);
            restored_workspaces.push(Workspace {
                id: jws.id.clone(),
                name: jws.name.clone(),
                tabs,
                active_tab_id,
                split_layout: None,
            });
        }

        let active_ws_id = restored_workspaces
            .iter()
            .find(|w| w.id == snapshot.active_workspace_id)
            .or_else(|| restored_workspaces.first())
            .map(|w| w.id.clone())
            .unwrap_or_default();

        if let Some(profile) = state.active_profile_mut() {
            profile.workspaces = restored_workspaces;
            profile.active_workspace_id = active_ws_id;
        }
        state.set_min_next_tab_id(next_tab_id);
    }
}

fn check_not_symlink(path: &Path) -> Result<bool, ShellError> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(ShellError::InvalidState(format!(
                    "refusing symlink path for session journal: {}",
                    path.display()
                )));
            }
            Ok(true)
        }
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(false),
        Err(err) => Err(ShellError::InvalidState(format!(
            "inspect session journal path: {err}"
        ))),
    }
}

fn write_temp_secure(path: &Path, payload: &[u8]) -> Result<(), ShellError> {
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts
        .open(path)
        .map_err(|err| ShellError::InvalidState(format!("open temp session journal: {err}")))?;
    file.write_all(payload)
        .map_err(|err| ShellError::InvalidState(format!("write temp session journal: {err}")))?;
    file.sync_all()
        .map_err(|err| ShellError::InvalidState(format!("sync temp session journal: {err}")))?;
    Ok(())
}
