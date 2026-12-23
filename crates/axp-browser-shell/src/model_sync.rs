//! Host tab reconciliation and overlay toggle helpers on [`ShellState`].

use crate::model::{GlanceModal, ShellState, SidebarMode, SplitNode, TabItem};

impl ShellState {
    /// Reconcile displayed tabs with authoritative host tabs without emitting echo commands.
    pub fn apply_host_tab_sync(
        &mut self,
        tabs: &[(u64, String, String)],
        active_tab_id: Option<u64>,
    ) {
        let mut max_id = 0u64;
        let synced_url = {
            let Some(ws) = self.active_workspace_mut() else {
                return;
            };
            let mut next_tabs = Vec::with_capacity(tabs.len());
            for (tab_id, title, url) in tabs {
                max_id = max_id.max(*tab_id);
                let prev = ws.tabs.iter().find(|t| t.tab_id == *tab_id);
                next_tabs.push(TabItem {
                    tab_id: *tab_id,
                    title: title.clone(),
                    url: url.clone(),
                    is_pinned: prev.is_some_and(|t| t.is_pinned),
                    tls_secure: url.starts_with("https://"),
                    agent_active: prev.is_some_and(|t| t.agent_active),
                });
            }
            let valid = |id: u64| next_tabs.iter().any(|t| t.tab_id == id);
            ws.active_tab_id = active_tab_id
                .filter(|id| valid(*id))
                .or(ws.active_tab_id.filter(|id| valid(*id)))
                .or_else(|| next_tabs.first().map(|t| t.tab_id));
            let mut layout = ws.split_layout.take();
            for old in &ws.tabs {
                if !valid(old.tab_id) {
                    layout = layout.and_then(|t| t.remove_tab(old.tab_id));
                }
            }
            ws.split_layout =
                layout.or_else(|| ws.active_tab_id.map(|tab_id| SplitNode::Leaf { tab_id }));
            ws.tabs = next_tabs;
            ws.active_tab_id
                .and_then(|id| ws.tabs.iter().find(|t| t.tab_id == id))
                .map(|t| t.url.clone())
        };
        if max_id > 0 {
            self.set_min_next_tab_id(max_id.saturating_add(1));
        }
        if !self.omnibox.focused {
            self.omnibox.text = synced_url.unwrap_or_default();
        }
    }

    /// Cycle the sidebar layout mode.
    pub fn toggle_sidebar(&mut self) -> SidebarMode {
        self.cycle_tab_layout()
    }

    /// Toggle visibility of the command palette.
    pub fn toggle_command_palette(&mut self) -> bool {
        self.command_palette.open = !self.command_palette.open;
        if !self.command_palette.open {
            self.command_palette.query.clear();
        }
        self.command_palette.open
    }

    /// Toggle visibility of the find bar.
    pub fn toggle_find_bar(&mut self) -> bool {
        self.find_bar.open = !self.find_bar.open;
        self.find_bar.open
    }

    /// Toggle visibility of the developer tools drawer.
    pub fn toggle_devtools(&mut self) -> bool {
        self.devtools.open = !self.devtools.open;
        self.devtools.open
    }

    /// Open the Glance preview modal with `url` and `title`.
    pub fn open_glance(&mut self, url: &str, title: &str) {
        self.glance = Some(GlanceModal {
            url: url.to_owned(),
            title: title.to_owned(),
        });
    }

    /// Close the Glance preview modal if open.
    pub fn close_glance(&mut self) {
        self.glance = None;
    }

    /// Cycle between regular top tabs and sidebar tab layouts.
    pub fn cycle_tab_layout(&mut self) -> SidebarMode {
        self.sidebar_mode = match self.sidebar_mode {
            SidebarMode::TopTabStrip => SidebarMode::VerticalExpanded,
            SidebarMode::VerticalExpanded => SidebarMode::VerticalCompact,
            SidebarMode::VerticalCompact => SidebarMode::AutoHide,
            SidebarMode::AutoHide => SidebarMode::TopTabStrip,
        };
        self.sidebar_mode
    }
}
