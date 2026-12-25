//! Live DevTools drawer state and row formatting for `axp-browser-shell`.

use axp_browser_proto::DevToolsSnapshot;

pub use axp_browser_ui::DevToolsTab;

/// Developer tools drawer state holding the latest live [`DevToolsSnapshot`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DevToolsState {
    /// Whether the DevTools drawer is visible.
    pub open: bool,
    /// Currently selected DevTools panel tab.
    pub active_tab: DevToolsTab,
    /// Latest bounded diagnostics snapshot received from the host.
    pub snapshot: DevToolsSnapshot,
    /// Zero-based vertical row scroll offset for the active tab body.
    pub scroll_offset: usize,
    /// Dock placement (`Bottom`, `Right`, or `Detached`).
    pub dock: crate::devtools_suite::DevToolsDock,
    /// Whether the bottom console drawer split is open inside another tab.
    pub console_drawer_open: bool,
    /// Whether the mobile device emulation frame is active over the page viewport.
    pub device_emulation: bool,
    /// Whether device emulation displays side-by-side desktop and mobile comparison mode.
    pub compare_split: bool,
    /// Active network throttling preset label in the device emulation toolbar.
    pub throttling: String,
    /// Device emulation viewport zoom percentage.
    pub zoom_percent: u16,
    /// Selected network request index opening the detail inspector drawer.
    pub selected_network_idx: Option<usize>,
    /// Active detail sub-tab inside the Network inspector (`0=Headers`, `1=Response`, `2=Timing`, `3=Initiator`).
    pub network_detail_tab: u8,
    /// Active network filter chip (`All`, `Doc`, `Fetch`, `JS`, `CSS`, `Img`, `Font`, `Errors`).
    pub network_filter: String,
    /// Whether network capture recording is active.
    pub network_recording: bool,
    /// Active Styles sub-tab (`0=Styles`, `1=Computed`, `2=Layout`).
    pub styles_subtab: u8,
    /// Active Storage sub-tab (`0=Cookies`, `1=Local storage`, `2=Session storage`).
    pub storage_subtab: u8,
    /// Selected AXP operation event index in the AXP inspector.
    pub selected_axp_idx: usize,
    /// Whether the sample debugger breakpoint is active in Sources.
    pub breakpoint_active: bool,
    /// Selected Performance flamegraph lane index (`0=Parse`, `1=Layout`, `2=Script`, `3=Paint`).
    pub selected_perf_lane: usize,
    /// Active Console filter (`All`, `Info`, `Warnings`, `Errors`).
    pub console_filter: String,
}

impl Default for DevToolsState {
    fn default() -> Self {
        Self {
            open: false,
            active_tab: DevToolsTab::default(),
            snapshot: DevToolsSnapshot::default(),
            scroll_offset: 0,
            dock: crate::devtools_suite::DevToolsDock::Bottom,
            console_drawer_open: false,
            device_emulation: false,
            compare_split: false,
            throttling: "No throttling".to_owned(),
            zoom_percent: 100,
            selected_network_idx: None,
            network_detail_tab: 0,
            network_filter: "All".to_owned(),
            network_recording: true,
            styles_subtab: 0,
            storage_subtab: 0,
            selected_axp_idx: 0,
            breakpoint_active: true,
            selected_perf_lane: 0,
            console_filter: "All".to_owned(),
        }
    }
}

impl DevToolsState {
    /// Switch the active DevTools tab and reset the scroll offset to zero.
    pub fn set_active_tab(&mut self, tab: DevToolsTab) {
        if self.active_tab != tab {
            self.active_tab = tab;
            self.scroll_offset = 0;
        }
    }

    /// Scroll the active tab body by `delta` rows, clamped to the available row range.
    pub fn scroll_rows(&mut self, delta: isize, visible_rows: usize) {
        let total = self.visible_rows_for_active_tab().len();
        let max_offset = total.saturating_sub(visible_rows.max(1));
        self.scroll_offset = self
            .scroll_offset
            .saturating_add_signed(delta)
            .min(max_offset);
    }

    /// Replace the stored snapshot with a row-capped copy and clamp `scroll_offset`.
    pub fn apply_snapshot(&mut self, snapshot: DevToolsSnapshot) {
        self.snapshot = snapshot.capped();
        let total = self.visible_rows_for_active_tab().len();
        if self.scroll_offset >= total {
            self.scroll_offset = total.saturating_sub(1);
        }
    }

    /// Format the rows to display inside the dock body for the currently selected tab.
    #[must_use]
    pub fn visible_rows_for_active_tab(&self) -> Vec<String> {
        let snap = &self.snapshot;
        match self.active_tab {
            DevToolsTab::Dom => snap
                .dom
                .iter()
                .map(|n| {
                    let indent = "  ".repeat(usize::from(n.depth.min(8)));
                    if n.text_preview.is_empty() {
                        format!("{indent}#{} <{}>", n.node_id, n.tag)
                    } else {
                        format!("{indent}#{} <{}> {}", n.node_id, n.tag, n.text_preview)
                    }
                })
                .collect(),
            DevToolsTab::Css => snap.css_rules.clone(),
            DevToolsTab::Network => snap
                .network
                .iter()
                .map(|e| {
                    format!(
                        "{} {} {} {}B {}ms",
                        e.status, e.method, e.url, e.bytes, e.duration_ms
                    )
                })
                .collect(),
            DevToolsTab::Console => snap
                .console
                .iter()
                .map(|c| match &c.source {
                    Some(src) => format!("[{}] {} ({src})", c.level, c.message),
                    None => format!("[{}] {}", c.level, c.message),
                })
                .collect(),
            DevToolsTab::Sources => snap
                .sources
                .iter()
                .map(|s| format!("{} {} ({}B)", s.kind, s.url, s.bytes))
                .collect(),
            DevToolsTab::Performance => {
                let p = snap.perf;
                vec![
                    format!("url: {}", snap.url),
                    format!("title: {}", snap.title),
                    format!("dom_nodes: {}", p.dom_nodes),
                    format!("layout_us: {}", p.layout_us),
                    format!("paint_us: {}", p.paint_us),
                    format!("script_us: {}", p.script_us),
                    format!("frame_bytes: {}", p.frame_bytes),
                ]
            }
            DevToolsTab::Storage => snap
                .storage
                .iter()
                .map(|e| format!("[{}] {} = {}", e.scope, e.key, e.value_preview))
                .collect(),
            DevToolsTab::AxpSemantic => snap.axp_summary.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axp_browser_proto::DevToolsDomNode;

    #[test]
    fn switching_tabs_resets_scroll_and_clamps_range() {
        let mut dt = DevToolsState::default();
        let mut snap = DevToolsSnapshot::default();
        for i in 0..20 {
            snap.push_dom(DevToolsDomNode {
                node_id: i,
                tag: "div".to_owned(),
                text_preview: format!("item-{i}"),
                depth: 1,
            });
            snap.push_css_rule(format!("rule-{i}"));
        }
        dt.apply_snapshot(snap);
        assert_eq!(dt.visible_rows_for_active_tab().len(), 20);

        dt.scroll_rows(10, 5);
        assert_eq!(dt.scroll_offset, 10);
        dt.scroll_rows(50, 5);
        assert_eq!(dt.scroll_offset, 15);

        dt.set_active_tab(DevToolsTab::Css);
        assert_eq!(dt.scroll_offset, 0);
        assert_eq!(dt.visible_rows_for_active_tab()[0], "rule-0");

        dt.set_active_tab(DevToolsTab::Performance);
        assert_eq!(dt.visible_rows_for_active_tab().len(), 7);
    }
}
