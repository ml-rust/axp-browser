//! Live DevTools drawer state and row formatting for `axp-browser-shell`.

use axp_browser_proto::DevToolsSnapshot;

/// Active tab inside the developer tools panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DevToolsTab {
    /// DOM tree inspector.
    #[default]
    Dom,
    /// Computed CSS inspector.
    Css,
    /// Network request log.
    Network,
    /// JavaScript console output.
    Console,
    /// Script and asset sources debugger.
    Sources,
    /// Performance timeline profiler.
    Performance,
    /// Storage and cache inspector.
    Storage,
    /// AXP semantic projection inspector.
    AxpSemantic,
}

impl DevToolsTab {
    /// Ordered tabs displayed inside the DevTools dock tab strip.
    pub const ALL: [Self; 8] = [
        Self::Dom,
        Self::Css,
        Self::Network,
        Self::Console,
        Self::Sources,
        Self::Performance,
        Self::Storage,
        Self::AxpSemantic,
    ];

    /// Short uppercase label for rendering in the DevTools tab strip.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Dom => "DOM",
            Self::Css => "CSS",
            Self::Network => "NET",
            Self::Console => "CON",
            Self::Sources => "SRC",
            Self::Performance => "PERF",
            Self::Storage => "STOR",
            Self::AxpSemantic => "AXP",
        }
    }
}

/// Developer tools drawer state holding the latest live [`DevToolsSnapshot`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DevToolsState {
    /// Whether the DevTools drawer is visible.
    pub open: bool,
    /// Currently selected DevTools panel tab.
    pub active_tab: DevToolsTab,
    /// Latest bounded diagnostics snapshot received from the host.
    pub snapshot: DevToolsSnapshot,
    /// Zero-based vertical row scroll offset for the active tab body.
    pub scroll_offset: usize,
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
