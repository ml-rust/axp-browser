//! Bounded DevTools snapshot schemas streamed over the presentation sideband.

use serde::{Deserialize, Serialize};

/// Maximum number of rows retained per DevTools collection in a single snapshot.
pub const MAX_DEVTOOLS_ROWS: usize = 256;

/// Summary of a single DOM node for the DevTools DOM inspector.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DevToolsDomNode {
    /// Stable node identifier within the active document.
    pub node_id: u64,
    /// Lowercase element tag name or `#text` for text nodes.
    pub tag: String,
    /// Short truncated preview of text content or key attributes.
    pub text_preview: String,
    /// Nesting depth relative to the document root.
    pub depth: u16,
}

/// Single log line displayed in the DevTools Console panel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DevToolsConsoleEntry {
    /// Log severity label (`info`, `warn`, `error`, `log`).
    pub level: String,
    /// Formatted console message text.
    pub message: String,
    /// Optional originating URL or script label.
    #[serde(default)]
    pub source: Option<String>,
}

/// Single request record displayed in the DevTools Network panel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DevToolsNetworkEntry {
    /// HTTP method (`GET`, `POST`, etc.).
    pub method: String,
    /// Request target URL.
    pub url: String,
    /// HTTP status code (`0` when pending or failed).
    pub status: u16,
    /// Transferred response payload size in bytes.
    pub bytes: u64,
    /// Elapsed request duration in milliseconds.
    pub duration_ms: u32,
}

/// Single key/value record displayed in the DevTools Storage panel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DevToolsStorageEntry {
    /// Storage area label (`cookie`, `local`, `session`, `cache`).
    pub scope: String,
    /// Entry key name.
    pub key: String,
    /// Truncated or redacted preview of the stored value.
    pub value_preview: String,
}

/// Single resource descriptor displayed in the DevTools Sources panel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DevToolsSourceEntry {
    /// Resource URL or inline label.
    pub url: String,
    /// Resource kind (`html`, `css`, `js`, `wasm`, `font`, `image`).
    pub kind: String,
    /// Resource byte size.
    pub bytes: u64,
}

/// Aggregated per-frame performance metrics displayed in the DevTools Performance panel.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DevToolsPerfMetrics {
    /// Total DOM node count in the active frame.
    pub dom_nodes: usize,
    /// Layout phase duration in microseconds.
    pub layout_us: u32,
    /// Software or GPU paint phase duration in microseconds.
    pub paint_us: u32,
    /// Script execution duration in microseconds.
    pub script_us: u32,
    /// Raw RGBA8 byte length of the captured frame.
    pub frame_bytes: u64,
}

/// Bounded snapshot of live tab diagnostics transferred with sideband frames.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DevToolsSnapshot {
    /// Active tab URL.
    #[serde(default)]
    pub url: String,
    /// Active tab title.
    #[serde(default)]
    pub title: String,
    /// Bounded list of DOM node summaries.
    #[serde(default)]
    pub dom: Vec<DevToolsDomNode>,
    /// Bounded list of computed CSS rule summaries.
    #[serde(default)]
    pub css_rules: Vec<String>,
    /// Bounded list of network request entries.
    #[serde(default)]
    pub network: Vec<DevToolsNetworkEntry>,
    /// Bounded list of console entries.
    #[serde(default)]
    pub console: Vec<DevToolsConsoleEntry>,
    /// Bounded list of source/asset entries.
    #[serde(default)]
    pub sources: Vec<DevToolsSourceEntry>,
    /// Aggregated performance metrics for the frame.
    #[serde(default)]
    pub perf: DevToolsPerfMetrics,
    /// Bounded list of storage entries.
    #[serde(default)]
    pub storage: Vec<DevToolsStorageEntry>,
    /// Bounded list of AXP semantic projection summary lines.
    #[serde(default)]
    pub axp_summary: Vec<String>,
}

impl DevToolsSnapshot {
    /// Truncate every collection in this snapshot to [`MAX_DEVTOOLS_ROWS`].
    #[must_use]
    pub fn capped(mut self) -> Self {
        self.dom.truncate(MAX_DEVTOOLS_ROWS);
        self.css_rules.truncate(MAX_DEVTOOLS_ROWS);
        self.network.truncate(MAX_DEVTOOLS_ROWS);
        self.console.truncate(MAX_DEVTOOLS_ROWS);
        self.sources.truncate(MAX_DEVTOOLS_ROWS);
        self.storage.truncate(MAX_DEVTOOLS_ROWS);
        self.axp_summary.truncate(MAX_DEVTOOLS_ROWS);
        self
    }

    /// Append a DOM node summary if below [`MAX_DEVTOOLS_ROWS`].
    pub fn push_dom(&mut self, node: DevToolsDomNode) {
        if self.dom.len() < MAX_DEVTOOLS_ROWS {
            self.dom.push(node);
        }
    }

    /// Append a CSS rule summary if below [`MAX_DEVTOOLS_ROWS`].
    pub fn push_css_rule(&mut self, rule: String) {
        if self.css_rules.len() < MAX_DEVTOOLS_ROWS {
            self.css_rules.push(rule);
        }
    }

    /// Append a network entry if below [`MAX_DEVTOOLS_ROWS`].
    pub fn push_network(&mut self, entry: DevToolsNetworkEntry) {
        if self.network.len() < MAX_DEVTOOLS_ROWS {
            self.network.push(entry);
        }
    }

    /// Append a console entry if below [`MAX_DEVTOOLS_ROWS`].
    pub fn push_console(&mut self, entry: DevToolsConsoleEntry) {
        if self.console.len() < MAX_DEVTOOLS_ROWS {
            self.console.push(entry);
        }
    }

    /// Append a source entry if below [`MAX_DEVTOOLS_ROWS`].
    pub fn push_source(&mut self, entry: DevToolsSourceEntry) {
        if self.sources.len() < MAX_DEVTOOLS_ROWS {
            self.sources.push(entry);
        }
    }

    /// Append a storage entry if below [`MAX_DEVTOOLS_ROWS`].
    pub fn push_storage(&mut self, entry: DevToolsStorageEntry) {
        if self.storage.len() < MAX_DEVTOOLS_ROWS {
            self.storage.push(entry);
        }
    }

    /// Append an AXP semantic summary line if below [`MAX_DEVTOOLS_ROWS`].
    pub fn push_axp_summary(&mut self, line: String) {
        if self.axp_summary.len() < MAX_DEVTOOLS_ROWS {
            self.axp_summary.push(line);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serde_round_trip_preserves_all_fields() {
        let mut snap = DevToolsSnapshot {
            url: "https://example.com".to_owned(),
            title: "Example".to_owned(),
            perf: DevToolsPerfMetrics {
                dom_nodes: 12,
                layout_us: 340,
                paint_us: 890,
                script_us: 45,
                frame_bytes: 1_024_000,
            },
            ..DevToolsSnapshot::default()
        };
        snap.push_dom(DevToolsDomNode {
            node_id: 1,
            tag: "body".to_owned(),
            text_preview: "hello".to_owned(),
            depth: 1,
        });
        snap.push_css_rule("body { margin: 0; }".to_owned());
        snap.push_network(DevToolsNetworkEntry {
            method: "GET".to_owned(),
            url: "https://example.com".to_owned(),
            status: 200,
            bytes: 4096,
            duration_ms: 18,
        });
        snap.push_console(DevToolsConsoleEntry {
            level: "info".to_owned(),
            message: "ready".to_owned(),
            source: Some("main.js:1".to_owned()),
        });
        snap.push_source(DevToolsSourceEntry {
            url: "https://example.com/main.js".to_owned(),
            kind: "js".to_owned(),
            bytes: 512,
        });
        snap.push_storage(DevToolsStorageEntry {
            scope: "local".to_owned(),
            key: "theme".to_owned(),
            value_preview: "light".to_owned(),
        });
        snap.push_axp_summary("heading: Example".to_owned());

        let json = serde_json::to_vec(&snap).expect("serialize");
        let decoded: DevToolsSnapshot = serde_json::from_slice(&json).expect("deserialize");
        assert_eq!(decoded, snap);
    }

    #[test]
    fn row_cap_enforced_by_push_and_capped() {
        let mut snap = DevToolsSnapshot::default();
        for i in 0..(MAX_DEVTOOLS_ROWS + 50) {
            snap.push_dom(DevToolsDomNode {
                node_id: i as u64,
                tag: "div".to_owned(),
                text_preview: String::new(),
                depth: 2,
            });
            snap.push_css_rule(format!("rule-{i}"));
            snap.push_network(DevToolsNetworkEntry {
                method: "GET".to_owned(),
                url: format!("https://example.com/{i}"),
                status: 200,
                bytes: 1,
                duration_ms: 1,
            });
            snap.push_console(DevToolsConsoleEntry {
                level: "log".to_owned(),
                message: format!("m-{i}"),
                source: None,
            });
            snap.push_source(DevToolsSourceEntry {
                url: format!("s-{i}.js"),
                kind: "js".to_owned(),
                bytes: 1,
            });
            snap.push_storage(DevToolsStorageEntry {
                scope: "local".to_owned(),
                key: format!("k-{i}"),
                value_preview: "v".to_owned(),
            });
            snap.push_axp_summary(format!("axp-{i}"));
        }

        assert_eq!(snap.dom.len(), MAX_DEVTOOLS_ROWS);
        assert_eq!(snap.css_rules.len(), MAX_DEVTOOLS_ROWS);
        assert_eq!(snap.network.len(), MAX_DEVTOOLS_ROWS);
        assert_eq!(snap.console.len(), MAX_DEVTOOLS_ROWS);
        assert_eq!(snap.sources.len(), MAX_DEVTOOLS_ROWS);
        assert_eq!(snap.storage.len(), MAX_DEVTOOLS_ROWS);
        assert_eq!(snap.axp_summary.len(), MAX_DEVTOOLS_ROWS);

        let mut oversized = DevToolsSnapshot::default();
        for i in 0..(MAX_DEVTOOLS_ROWS + 10) {
            oversized.axp_summary.push(format!("x-{i}"));
            oversized.css_rules.push(format!("r-{i}"));
        }
        let capped = oversized.capped();
        assert_eq!(capped.axp_summary.len(), MAX_DEVTOOLS_ROWS);
        assert_eq!(capped.css_rules.len(), MAX_DEVTOOLS_ROWS);
    }
}
