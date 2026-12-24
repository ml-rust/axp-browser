//! Bounded per-tab session history and active-tab tracking for the host server.

use std::collections::HashMap;
use std::sync::Arc;

use tokio::sync::Notify;

/// Maximum number of history entries retained per tab.
pub const MAX_TAB_HISTORY: usize = 64;

/// Summary of a tab's current session history cursor and bounds.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HistoryState {
    /// Zero-based index of the active entry.
    pub index: usize,
    /// Total number of entries stored for the tab.
    pub len: usize,
    /// Whether stepping backward is possible (`index > 0`).
    pub can_go_back: bool,
    /// Whether stepping forward is possible (`index + 1 < len`).
    pub can_go_forward: bool,
}

#[derive(Debug, Clone)]
struct TabHistory {
    entries: Vec<String>,
    index: usize,
    script_redirects: usize,
}

impl TabHistory {
    fn state(&self) -> HistoryState {
        let len = self.entries.len();
        HistoryState {
            index: self.index,
            len,
            can_go_back: self.index > 0,
            can_go_forward: self.index.saturating_add(1) < len,
        }
    }
}

/// Host-owned store mapping open tab IDs to bounded session history stacks.
#[derive(Debug)]
pub(crate) struct TabHistoryStore {
    stacks: HashMap<u64, TabHistory>,
    active_tab_id: Option<u64>,
    live_wake: Arc<Notify>,
}

impl Default for TabHistoryStore {
    fn default() -> Self {
        Self {
            stacks: HashMap::new(),
            active_tab_id: None,
            live_wake: Arc::new(Notify::new()),
        }
    }
}

impl TabHistoryStore {
    /// Return the shared wakeup handle notified whenever tabs are opened, navigated, or interacted with.
    pub(crate) fn live_wake(&self) -> Arc<Notify> {
        Arc::clone(&self.live_wake)
    }

    /// Initialize a newly opened tab's history at `url` and mark it active.
    pub(crate) fn init_tab(&mut self, tab_id: u64, url: String) {
        self.stacks.insert(
            tab_id,
            TabHistory {
                entries: vec![url],
                index: 0,
                script_redirects: 0,
            },
        );
        self.active_tab_id = Some(tab_id);
        self.live_wake.notify_one();
    }

    /// Push a new navigation URL, truncating any forward tail and capping length.
    pub(crate) fn push(&mut self, tab_id: u64, url: String) -> HistoryState {
        let Some(stack) = self.stacks.get_mut(&tab_id) else {
            self.stacks.insert(
                tab_id,
                TabHistory {
                    entries: vec![url],
                    index: 0,
                    script_redirects: 0,
                },
            );
            return HistoryState {
                index: 0,
                len: 1,
                can_go_back: false,
                can_go_forward: false,
            };
        };
        stack.entries.truncate(stack.index.saturating_add(1));
        stack.entries.push(url);
        if stack.entries.len() > MAX_TAB_HISTORY {
            stack.entries.remove(0);
        }
        stack.index = stack.entries.len().saturating_sub(1);
        stack.state()
    }

    /// Replace the current history entry URL without pushing a new entry (`location.replace`).
    pub(crate) fn replace_current(&mut self, tab_id: u64, url: String) -> HistoryState {
        let Some(stack) = self.stacks.get_mut(&tab_id) else {
            return self.push(tab_id, url);
        };
        if let Some(slot) = stack.entries.get_mut(stack.index) {
            *slot = url;
            stack.state()
        } else {
            self.push(tab_id, url)
        }
    }

    /// Attempt to consume one script-redirect slot for `tab_id` up to `limit`.
    ///
    /// Returns `true` when allowed (and increments the counter), or `false` when the cap is reached.
    pub(crate) fn try_consume_script_redirect(&mut self, tab_id: u64, limit: usize) -> bool {
        let Some(stack) = self.stacks.get_mut(&tab_id) else {
            return false;
        };
        if stack.script_redirects >= limit {
            return false;
        }
        stack.script_redirects = stack.script_redirects.saturating_add(1);
        true
    }

    /// Reset the consecutive script-redirect counter for `tab_id` after real user input.
    pub(crate) fn reset_script_redirects(&mut self, tab_id: u64) {
        if let Some(stack) = self.stacks.get_mut(&tab_id) {
            stack.script_redirects = 0;
        }
        self.live_wake.notify_one();
    }

    /// Peek the previous history entry without mutating the active cursor.
    pub(crate) fn peek_back(&self, tab_id: u64) -> Option<(usize, String)> {
        let stack = self.stacks.get(&tab_id)?;
        if stack.index == 0 {
            return None;
        }
        let target_idx = stack.index - 1;
        stack
            .entries
            .get(target_idx)
            .cloned()
            .map(|url| (target_idx, url))
    }

    /// Peek the next history entry without mutating the active cursor.
    pub(crate) fn peek_forward(&self, tab_id: u64) -> Option<(usize, String)> {
        let stack = self.stacks.get(&tab_id)?;
        let target_idx = stack.index.checked_add(1)?;
        stack
            .entries
            .get(target_idx)
            .cloned()
            .map(|url| (target_idx, url))
    }

    /// Commit a completed `back` or `forward` navigation index and return the updated state.
    pub(crate) fn commit_index(&mut self, tab_id: u64, new_index: usize) -> HistoryState {
        let Some(stack) = self.stacks.get_mut(&tab_id) else {
            return HistoryState::default();
        };
        if new_index < stack.entries.len() {
            stack.index = new_index;
        }
        stack.state()
    }

    /// Return the URL at the tab's current history index, if tracked.
    pub(crate) fn current(&self, tab_id: u64) -> Option<String> {
        let stack = self.stacks.get(&tab_id)?;
        stack.entries.get(stack.index).cloned()
    }

    /// Return the current [`HistoryState`] for `tab_id`.
    pub(crate) fn state(&self, tab_id: u64) -> HistoryState {
        self.stacks
            .get(&tab_id)
            .map_or_else(HistoryState::default, TabHistory::state)
    }

    /// Return the currently active tab ID, if any tab is open.
    pub(crate) const fn active_tab_id(&self) -> Option<u64> {
        self.active_tab_id
    }

    /// Set the active tab ID.
    pub(crate) const fn set_active_tab(&mut self, tab_id: u64) {
        self.active_tab_id = Some(tab_id);
    }

    /// Drop a closed tab's history and reassign `active_tab_id` if needed.
    pub(crate) fn remove_tab(&mut self, tab_id: u64) {
        self.stacks.remove(&tab_id);
        if self.active_tab_id == Some(tab_id) {
            self.active_tab_id = self.stacks.keys().copied().min();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn init_push_truncate_and_step() {
        let mut store = TabHistoryStore::default();
        store.init_tab(1, "https://a.test/".to_owned());
        assert_eq!(store.active_tab_id(), Some(1));
        assert_eq!(
            store.state(1),
            HistoryState {
                index: 0,
                len: 1,
                can_go_back: false,
                can_go_forward: false,
            }
        );
        assert_eq!(store.peek_back(1), None);
        assert_eq!(store.peek_forward(1), None);

        store.push(1, "https://b.test/".to_owned());
        store.push(1, "https://c.test/".to_owned());
        assert_eq!(store.peek_back(1), Some((1, "https://b.test/".to_owned())));
        let st = store.commit_index(1, 1);
        assert_eq!(
            st,
            HistoryState {
                index: 1,
                len: 3,
                can_go_back: true,
                can_go_forward: true,
            }
        );
        assert_eq!(
            store.peek_forward(1),
            Some((2, "https://c.test/".to_owned()))
        );

        let st = store.push(1, "https://d.test/".to_owned());
        assert_eq!(
            st,
            HistoryState {
                index: 2,
                len: 3,
                can_go_back: true,
                can_go_forward: false,
            }
        );
        assert_eq!(store.current(1).as_deref(), Some("https://d.test/"));
    }

    #[test]
    fn push_caps_history_at_max_tab_history() {
        let mut store = TabHistoryStore::default();
        store.init_tab(1, "https://example.test/0".to_owned());
        for i in 1..=(MAX_TAB_HISTORY + 5) {
            store.push(1, format!("https://example.test/{i}"));
        }
        let st = store.state(1);
        assert_eq!(st.len, MAX_TAB_HISTORY);
        assert_eq!(st.index, MAX_TAB_HISTORY - 1);
        assert!(st.can_go_back);
        assert!(!st.can_go_forward);
        assert_eq!(store.current(1).as_deref(), Some("https://example.test/69"));
    }

    #[test]
    fn remove_tab_reassigns_active_to_smallest_remaining_or_none() {
        let mut store = TabHistoryStore::default();
        store.init_tab(5, "https://five.test/".to_owned());
        store.init_tab(2, "https://two.test/".to_owned());
        store.init_tab(9, "https://nine.test/".to_owned());
        assert_eq!(store.active_tab_id(), Some(9));

        store.remove_tab(9);
        assert_eq!(store.active_tab_id(), Some(2));
        store.remove_tab(5);
        assert_eq!(store.active_tab_id(), Some(2));
        store.remove_tab(2);
        assert_eq!(store.active_tab_id(), None);
    }

    #[test]
    fn replace_current_updates_url_without_adding_history_entry() {
        let mut store = TabHistoryStore::default();
        store.init_tab(1, "https://a.test/start".to_owned());
        let st = store.replace_current(1, "https://a.test/replaced".to_owned());
        assert_eq!(st.len, 1);
        assert_eq!(st.index, 0);
        assert!(!st.can_go_back);
        assert!(!st.can_go_forward);
        assert_eq!(store.current(1).as_deref(), Some("https://a.test/replaced"));
    }
}
