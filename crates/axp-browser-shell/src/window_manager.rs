//! Multi-window shell coordinator supporting independent windows and tab drag-detach.

use std::collections::BTreeMap;

use crate::model::{ShellState, SplitNode, TabItem};

/// Stable identifier for a desktop shell window managed by [`WindowManager`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ShellWindowId(pub u64);

/// Coordinator owning multiple independent [`ShellState`] windows and cross-window tab transfers.
#[derive(Debug, Clone)]
pub struct WindowManager {
    windows: BTreeMap<ShellWindowId, ShellState>,
    active_window: Option<ShellWindowId>,
    next_window_id: u64,
}

impl Default for WindowManager {
    fn default() -> Self {
        Self::new()
    }
}

impl WindowManager {
    /// Construct an empty [`WindowManager`].
    #[must_use]
    pub fn new() -> Self {
        Self {
            windows: BTreeMap::new(),
            active_window: None,
            next_window_id: 1,
        }
    }

    /// Create a new window initialized with `profile_id` and an optional `initial_url`.
    pub fn create_window(&mut self, profile_id: &str, initial_url: Option<&str>) -> ShellWindowId {
        let id = ShellWindowId(self.next_window_id);
        self.next_window_id = self.next_window_id.saturating_add(1);
        let state = ShellState::new(profile_id, initial_url);
        self.windows.insert(id, state);
        self.active_window = Some(id);
        id
    }

    /// Detach `tab_id` from `src_window` into a newly created window.
    ///
    /// Preserves the tab URL, title, profile, pinned/TLS/agent flags, and scroll offset.
    /// Closes `src_window` when it becomes empty unless it is the last remaining window.
    pub fn detach_tab_to_new_window(
        &mut self,
        src_window: ShellWindowId,
        tab_id: u64,
    ) -> Option<ShellWindowId> {
        let (tab, profile_id, scroll_offset) = {
            let extracted = self.extract_tab(src_window, tab_id)?;
            (extracted.tab, extracted.profile_id, extracted.scroll_offset)
        };
        let new_id = self.create_window(&profile_id, Some(&tab.url));
        if let Some(dst) = self.windows.get_mut(&new_id) {
            let moved_id = tab.tab_id;
            let moved_url = tab.url.clone();
            if let Some(ws) = dst.active_workspace_mut() {
                ws.tabs.push(tab);
                ws.active_tab_id = Some(moved_id);
                ws.split_layout = Some(SplitNode::Leaf { tab_id: moved_id });
            }
            dst.omnibox.text = moved_url;
            if let Some(offset) = scroll_offset {
                dst.scroll_offsets.insert(moved_id, offset);
            }
        }
        self.close_if_empty_and_not_last(src_window);
        self.active_window = Some(new_id);
        Some(new_id)
    }

    /// Move `tab_id` from `src_window` into the active workspace of `dst_window`.
    ///
    /// Preserves the tab title, URL, flags, and scroll offset. Closes `src_window` if it
    /// becomes empty and is not the last remaining window.
    pub fn move_tab_to_window(
        &mut self,
        src_window: ShellWindowId,
        tab_id: u64,
        dst_window: ShellWindowId,
    ) -> bool {
        if src_window == dst_window || !self.windows.contains_key(&dst_window) {
            return false;
        }
        let Some(ExtractedTab {
            tab, scroll_offset, ..
        }) = self.extract_tab(src_window, tab_id)
        else {
            return false;
        };
        if let Some(dst) = self.windows.get_mut(&dst_window) {
            let moved_id = tab.tab_id;
            let moved_url = tab.url.clone();
            if let Some(ws) = dst.active_workspace_mut() {
                ws.tabs.push(tab);
                ws.active_tab_id = Some(moved_id);
                if ws.split_layout.is_none() {
                    ws.split_layout = Some(SplitNode::Leaf { tab_id: moved_id });
                }
            }
            dst.omnibox.text = moved_url;
            if let Some(offset) = scroll_offset {
                dst.scroll_offsets.insert(moved_id, offset);
            }
        }
        self.close_if_empty_and_not_last(src_window);
        self.active_window = Some(dst_window);
        true
    }

    /// Close `window_id`, returning `true` if the window existed and was removed.
    pub fn close_window(&mut self, window_id: ShellWindowId) -> bool {
        let removed = self.windows.remove(&window_id).is_some();
        if removed && self.active_window == Some(window_id) {
            self.active_window = self.windows.keys().next().copied();
        }
        removed
    }

    /// Borrow a window's [`ShellState`] by ID.
    #[must_use]
    pub fn window(&self, id: ShellWindowId) -> Option<&ShellState> {
        self.windows.get(&id)
    }

    /// Mutably borrow a window's [`ShellState`] by ID.
    pub fn window_mut(&mut self, id: ShellWindowId) -> Option<&mut ShellState> {
        self.windows.get_mut(&id)
    }

    /// Return the currently focused window ID, if any window is open.
    #[must_use]
    pub fn active_window_id(&self) -> Option<ShellWindowId> {
        self.active_window
    }

    /// Set the active window ID if `id` refers to an open window.
    pub fn set_active_window(&mut self, id: ShellWindowId) -> bool {
        if self.windows.contains_key(&id) {
            self.active_window = Some(id);
            true
        } else {
            false
        }
    }

    /// Return the number of open windows.
    #[must_use]
    pub fn window_count(&self) -> usize {
        self.windows.len()
    }

    /// Return all open window IDs in creation order.
    #[must_use]
    pub fn window_ids(&self) -> Vec<ShellWindowId> {
        self.windows.keys().copied().collect()
    }

    fn extract_tab(&mut self, src_window: ShellWindowId, tab_id: u64) -> Option<ExtractedTab> {
        let src = self.windows.get_mut(&src_window)?;
        let mut found: Option<(TabItem, String)> = None;
        for profile in &mut src.profiles {
            for ws in &mut profile.workspaces {
                if let Some(pos) = ws.tabs.iter().position(|t| t.tab_id == tab_id) {
                    let tab = ws.tabs.remove(pos);
                    ws.split_layout = ws
                        .split_layout
                        .take()
                        .and_then(|tree| tree.remove_tab(tab_id));
                    if ws.active_tab_id == Some(tab_id) {
                        ws.active_tab_id = ws.tabs.last().map(|t| t.tab_id);
                    }
                    if ws.split_layout.is_none()
                        && let Some(active) = ws.active_tab_id
                    {
                        ws.split_layout = Some(SplitNode::Leaf { tab_id: active });
                    }
                    found = Some((tab, profile.meta.id.clone()));
                    break;
                }
            }
            if found.is_some() {
                break;
            }
        }
        let (tab, profile_id) = found?;
        let scroll_offset = src.scroll_offsets.remove(&tab_id);
        let next_url = src.active_tab().map(|t| t.url.clone());
        match next_url {
            Some(url) => src.omnibox.text = url,
            None => src.omnibox.text.clear(),
        }
        Some(ExtractedTab {
            tab,
            profile_id,
            scroll_offset,
        })
    }

    fn close_if_empty_and_not_last(&mut self, window_id: ShellWindowId) {
        if self.windows.len() <= 1 {
            return;
        }
        let is_empty = self.windows.get(&window_id).is_some_and(|state| {
            state
                .profiles
                .iter()
                .all(|p| p.workspaces.iter().all(|w| w.tabs.is_empty()))
        });
        if is_empty {
            self.close_window(window_id);
        }
    }
}

struct ExtractedTab {
    tab: TabItem,
    profile_id: String,
    scroll_offset: Option<(f32, f32)>,
}
