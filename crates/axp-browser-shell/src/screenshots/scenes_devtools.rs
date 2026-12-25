//! Deterministic dual-theme DevTools Studio screenshot scenes covering
//! Network, Network Timing detail, Console, Sources, Performance, Storage,
//! AXP Semantic inspector, Right-docked Layout/Box Model, and Device Emulation.

use axp_browser_proto::{
    DevToolsConsoleEntry, DevToolsDomNode, DevToolsNetworkEntry, DevToolsPerfMetrics,
    DevToolsSnapshot, DevToolsSourceEntry, DevToolsStorageEntry, LayoutPreference, ThemePreference,
};

use crate::devtools::DevToolsTab;
use crate::devtools_suite::DevToolsDock;
use crate::interaction::UiInteractionState;
use crate::model::{ShellState, SidebarMode, ThemeMode};
use crate::screenshots::spec::{FixtureKind, ShowcaseShot};

const HERO_URL: &str = "https://docs.browsr.dev/architecture";

const HERO_TABS: &[(u64, &str, &str)] = &[
    (1, "Browsr Architecture", HERO_URL),
    (
        2,
        "AXP 1.0 Specification",
        "https://spec.browsr.dev/axp/1.0",
    ),
    (3, "Renderer Benchmarks", "https://perf.browsr.dev/nightly"),
];

const DEVTOOLS_MIN_VIEWPORT_RATIO: f64 = 0.30;
const DEVTOOLS_MIN_WEB_PANE_FIDELITY: f64 = 0.20;

/// Return the nine DevTools Studio dual-theme screenshot definitions.
#[must_use]
pub(crate) fn devtools_studio_shots() -> Vec<ShowcaseShot> {
    vec![
        shot(
            "devtools-network",
            "DevTools Network Panel",
            "Browsr bottom-docked DevTools Network waterfall with active recording and console drawer",
            build_devtools_network,
        ),
        shot(
            "devtools-network-detail",
            "DevTools Network Timing Detail",
            "Browsr DevTools Network inspector showing the timing breakdown for a failed 503 request",
            build_devtools_network_detail,
        ),
        shot(
            "devtools-console",
            "DevTools Console Panel",
            "Browsr DevTools Console log with info, warning, error, command, and result entries",
            build_devtools_console,
        ),
        shot(
            "devtools-sources",
            "DevTools Sources Panel",
            "Browsr DevTools Sources workspace showing page scripts and an active breakpoint",
            build_devtools_sources,
        ),
        shot(
            "devtools-performance",
            "DevTools Performance Panel",
            "Browsr DevTools Performance timeline with populated frame metrics and selected Layout lane",
            build_devtools_performance,
        ),
        shot(
            "devtools-storage",
            "DevTools Storage Panel",
            "Browsr DevTools Storage inspector listing cookies, local storage, and session entries",
            build_devtools_storage,
        ),
        shot(
            "devtools-axp",
            "DevTools AXP Semantic Inspector",
            "Browsr DevTools AXP Semantic panel highlighting structured page landmarks and tables",
            build_devtools_axp,
        ),
        shot(
            "devtools-dock-right",
            "DevTools Right-Docked Layout",
            "Browsr right-docked DevTools Elements inspector displaying the Layout and box model diagram",
            build_devtools_dock_right,
        ),
        ShowcaseShot {
            slug: "devtools-emulation",
            title: "DevTools Device Emulation",
            alt: "Browsr DevTools single-view Device Toolbar and bezel-free mobile reflow canvas with Computed styles",
            fixture: FixtureKind::HeroEditorial,
            min_viewport_area_ratio: DEVTOOLS_MIN_VIEWPORT_RATIO,
            min_web_pane_fidelity: 0.0,
            audit_redaction: false,
            builder: build_devtools_emulation,
        },
    ]
}

fn shot(
    slug: &'static str,
    title: &'static str,
    alt: &'static str,
    builder: fn(ThemeMode) -> (ShellState, UiInteractionState),
) -> ShowcaseShot {
    ShowcaseShot {
        slug,
        title,
        alt,
        fixture: FixtureKind::HeroEditorial,
        min_viewport_area_ratio: DEVTOOLS_MIN_VIEWPORT_RATIO,
        min_web_pane_fidelity: DEVTOOLS_MIN_WEB_PANE_FIDELITY,
        audit_redaction: false,
        builder,
    }
}

fn theme_preference(theme: ThemeMode) -> ThemePreference {
    match theme {
        ThemeMode::Light => ThemePreference::Light,
        ThemeMode::Dark | ThemeMode::System => ThemePreference::Dark,
    }
}

fn build_base_state(theme: ThemeMode) -> ShellState {
    let mut state = ShellState::new("Personal", None);
    state.settings.theme = theme_preference(theme);
    state.settings.layout = LayoutPreference::TabsOnSide;
    state.settings.onboarding_completed = true;
    state.sync_from_settings();
    state.sidebar_mode = SidebarMode::VerticalExpanded;
    state.theme_mode = match theme {
        ThemeMode::Light => ThemeMode::Light,
        ThemeMode::Dark | ThemeMode::System => ThemeMode::Dark,
    };

    let tab_tuples: Vec<(u64, String, String)> = HERO_TABS
        .iter()
        .map(|(id, title, url)| (*id, (*title).to_owned(), (*url).to_owned()))
        .collect();
    state.apply_host_tab_sync(&tab_tuples, Some(1));
    state.devtools.open = true;
    state.devtools.dock = DevToolsDock::Bottom;
    state
}

fn sample_dom_nodes() -> Vec<DevToolsDomNode> {
    vec![
        DevToolsDomNode {
            node_id: 1,
            tag: "html".to_owned(),
            text_preview: "lang=\"en\"".to_owned(),
            depth: 0,
        },
        DevToolsDomNode {
            node_id: 2,
            tag: "body".to_owned(),
            text_preview: "class=\"editorial\"".to_owned(),
            depth: 1,
        },
        DevToolsDomNode {
            node_id: 3,
            tag: "main".to_owned(),
            text_preview: "class=\"page\"".to_owned(),
            depth: 2,
        },
        DevToolsDomNode {
            node_id: 4,
            tag: "h1".to_owned(),
            text_preview: "Process-isolated rendering".to_owned(),
            depth: 3,
        },
        DevToolsDomNode {
            node_id: 5,
            tag: "table".to_owned(),
            text_preview: "id=\"readiness\"".to_owned(),
            depth: 3,
        },
        DevToolsDomNode {
            node_id: 6,
            tag: "pre".to_owned(),
            text_preview: "class=\"pipeline\"".to_owned(),
            depth: 3,
        },
    ]
}

fn sample_network_entries() -> Vec<DevToolsNetworkEntry> {
    vec![
        DevToolsNetworkEntry {
            method: "GET".to_owned(),
            url: HERO_URL.to_owned(),
            status: 200,
            bytes: 18_420,
            duration_ms: 42,
        },
        DevToolsNetworkEntry {
            method: "GET".to_owned(),
            url: "https://docs.browsr.dev/assets/styles.css".to_owned(),
            status: 200,
            bytes: 12_840,
            duration_ms: 28,
        },
        DevToolsNetworkEntry {
            method: "GET".to_owned(),
            url: "https://docs.browsr.dev/assets/reader.js".to_owned(),
            status: 200,
            bytes: 24_610,
            duration_ms: 64,
        },
        DevToolsNetworkEntry {
            method: "GET".to_owned(),
            url: "https://docs.browsr.dev/assets/map.js".to_owned(),
            status: 200,
            bytes: 31_900,
            duration_ms: 81,
        },
        DevToolsNetworkEntry {
            method: "GET".to_owned(),
            url: "https://docs.browsr.dev/fonts/inter-var.woff2".to_owned(),
            status: 200,
            bytes: 94_120,
            duration_ms: 112,
        },
        DevToolsNetworkEntry {
            method: "GET".to_owned(),
            url: "https://docs.browsr.dev/media/pipeline-hero.webp".to_owned(),
            status: 200,
            bytes: 68_450,
            duration_ms: 95,
        },
        DevToolsNetworkEntry {
            method: "GET".to_owned(),
            url: "https://docs.browsr.dev/api/maps/route?from=kl&to=pg".to_owned(),
            status: 503,
            bytes: 412,
            duration_ms: 248,
        },
        DevToolsNetworkEntry {
            method: "POST".to_owned(),
            url: "https://docs.browsr.dev/api/telemetry/vitals".to_owned(),
            status: 204,
            bytes: 0,
            duration_ms: 33,
        },
    ]
}

fn sample_console_entries() -> Vec<DevToolsConsoleEntry> {
    vec![
        DevToolsConsoleEntry {
            level: "info".to_owned(),
            message: "Initialized isolated reader runtime (142 DOM nodes)".to_owned(),
            source: Some("reader.js:4".to_owned()),
        },
        DevToolsConsoleEntry {
            level: "warn".to_owned(),
            message: "Map route tile cache stale; revalidating upstream endpoint".to_owned(),
            source: Some("map.js:16".to_owned()),
        },
        DevToolsConsoleEntry {
            level: "error".to_owned(),
            message: "GET /api/maps/route failed with 503 Service Unavailable".to_owned(),
            source: Some("map.js:42".to_owned()),
        },
        DevToolsConsoleEntry {
            level: "cmd".to_owned(),
            message: "document.querySelectorAll('table').length".to_owned(),
            source: Some("reader.js:48".to_owned()),
        },
        DevToolsConsoleEntry {
            level: "result".to_owned(),
            message: "1".to_owned(),
            source: Some("reader.js:48".to_owned()),
        },
    ]
}

fn sample_sources_entries() -> Vec<DevToolsSourceEntry> {
    vec![
        DevToolsSourceEntry {
            url: "https://docs.browsr.dev/index.html".to_owned(),
            kind: "html".to_owned(),
            bytes: 18_420,
        },
        DevToolsSourceEntry {
            url: "https://docs.browsr.dev/assets/styles.css".to_owned(),
            kind: "css".to_owned(),
            bytes: 12_840,
        },
        DevToolsSourceEntry {
            url: "https://docs.browsr.dev/assets/reader.js".to_owned(),
            kind: "js".to_owned(),
            bytes: 24_610,
        },
        DevToolsSourceEntry {
            url: "https://docs.browsr.dev/assets/map.js".to_owned(),
            kind: "js".to_owned(),
            bytes: 31_900,
        },
    ]
}

fn sample_storage_entries() -> Vec<DevToolsStorageEntry> {
    vec![
        DevToolsStorageEntry {
            scope: "cookie".to_owned(),
            key: "session".to_owned(),
            value_preview: "[HttpOnly · hidden]".to_owned(),
        },
        DevToolsStorageEntry {
            scope: "cookie".to_owned(),
            key: "locale".to_owned(),
            value_preview: "en-MY".to_owned(),
        },
        DevToolsStorageEntry {
            scope: "local".to_owned(),
            key: "reader.theme".to_owned(),
            value_preview: "system".to_owned(),
        },
        DevToolsStorageEntry {
            scope: "local".to_owned(),
            key: "reader.fontScale".to_owned(),
            value_preview: "1.0".to_owned(),
        },
        DevToolsStorageEntry {
            scope: "session".to_owned(),
            key: "route.lastQuery".to_owned(),
            value_preview: "kl->pg".to_owned(),
        },
        DevToolsStorageEntry {
            scope: "session".to_owned(),
            key: "nav.scrollY".to_owned(),
            value_preview: "0".to_owned(),
        },
    ]
}

fn build_devtools_network(theme: ThemeMode) -> (ShellState, UiInteractionState) {
    let mut state = build_base_state(theme);
    state.devtools.set_active_tab(DevToolsTab::Network);
    state.devtools.network_recording = true;
    state.devtools.console_drawer_open = true;
    state.devtools.apply_snapshot(DevToolsSnapshot {
        url: HERO_URL.to_owned(),
        title: "Browsr Architecture".to_owned(),
        network: sample_network_entries(),
        console: vec![
            DevToolsConsoleEntry {
                level: "warn".to_owned(),
                message: "Map route tile cache stale; revalidating upstream endpoint".to_owned(),
                source: Some("map.js:16".to_owned()),
            },
            DevToolsConsoleEntry {
                level: "error".to_owned(),
                message: "GET /api/maps/route failed with 503 Service Unavailable".to_owned(),
                source: Some("map.js:42".to_owned()),
            },
        ],
        ..DevToolsSnapshot::default()
    });
    let interaction = UiInteractionState::settled_for(&state);
    (state, interaction)
}

fn build_devtools_network_detail(theme: ThemeMode) -> (ShellState, UiInteractionState) {
    let mut state = build_base_state(theme);
    state.devtools.set_active_tab(DevToolsTab::Network);
    state.devtools.network_recording = true;
    state.devtools.selected_network_idx = Some(6);
    state.devtools.network_detail_tab = 2;
    state.devtools.apply_snapshot(DevToolsSnapshot {
        url: HERO_URL.to_owned(),
        title: "Browsr Architecture".to_owned(),
        network: sample_network_entries(),
        ..DevToolsSnapshot::default()
    });
    let interaction = UiInteractionState::settled_for(&state);
    (state, interaction)
}

fn build_devtools_console(theme: ThemeMode) -> (ShellState, UiInteractionState) {
    let mut state = build_base_state(theme);
    state.devtools.set_active_tab(DevToolsTab::Console);
    state.devtools.apply_snapshot(DevToolsSnapshot {
        url: HERO_URL.to_owned(),
        title: "Browsr Architecture".to_owned(),
        console: sample_console_entries(),
        ..DevToolsSnapshot::default()
    });
    let interaction = UiInteractionState::settled_for(&state);
    (state, interaction)
}

fn build_devtools_sources(theme: ThemeMode) -> (ShellState, UiInteractionState) {
    let mut state = build_base_state(theme);
    state.devtools.set_active_tab(DevToolsTab::Sources);
    state.devtools.breakpoint_active = true;
    state.devtools.apply_snapshot(DevToolsSnapshot {
        url: HERO_URL.to_owned(),
        title: "Browsr Architecture".to_owned(),
        sources: sample_sources_entries(),
        ..DevToolsSnapshot::default()
    });
    let interaction = UiInteractionState::settled_for(&state);
    (state, interaction)
}

fn build_devtools_performance(theme: ThemeMode) -> (ShellState, UiInteractionState) {
    let mut state = build_base_state(theme);
    state.devtools.set_active_tab(DevToolsTab::Performance);
    state.devtools.selected_perf_lane = 1;
    state.devtools.apply_snapshot(DevToolsSnapshot {
        url: HERO_URL.to_owned(),
        title: "Browsr Architecture".to_owned(),
        perf: DevToolsPerfMetrics {
            dom_nodes: 142,
            layout_us: 1840,
            paint_us: 6210,
            script_us: 3420,
            frame_bytes: 518_400,
        },
        ..DevToolsSnapshot::default()
    });
    let interaction = UiInteractionState::settled_for(&state);
    (state, interaction)
}

fn build_devtools_storage(theme: ThemeMode) -> (ShellState, UiInteractionState) {
    let mut state = build_base_state(theme);
    state.devtools.set_active_tab(DevToolsTab::Storage);
    state.devtools.storage_subtab = 0;
    state.devtools.apply_snapshot(DevToolsSnapshot {
        url: HERO_URL.to_owned(),
        title: "Browsr Architecture".to_owned(),
        storage: sample_storage_entries(),
        ..DevToolsSnapshot::default()
    });
    let interaction = UiInteractionState::settled_for(&state);
    (state, interaction)
}

fn build_devtools_axp(theme: ThemeMode) -> (ShellState, UiInteractionState) {
    let mut state = build_base_state(theme);
    state.devtools.set_active_tab(DevToolsTab::AxpSemantic);
    state.devtools.selected_axp_idx = 1;
    state.devtools.apply_snapshot(DevToolsSnapshot {
        url: HERO_URL.to_owned(),
        title: "Browsr Architecture".to_owned(),
        axp_summary: vec![
            "r18 heading · Process-isolated rendering".to_owned(),
            "r19 table · Subsystem Readiness".to_owned(),
            "r04 code · Deterministic Frame Pipeline".to_owned(),
        ],
        ..DevToolsSnapshot::default()
    });
    let interaction = UiInteractionState::settled_for(&state);
    (state, interaction)
}

fn build_devtools_dock_right(theme: ThemeMode) -> (ShellState, UiInteractionState) {
    let mut state = build_base_state(theme);
    state.devtools.set_active_tab(DevToolsTab::Dom);
    state.devtools.dock = DevToolsDock::Right;
    state.devtools.styles_subtab = 2;
    state.devtools.apply_snapshot(DevToolsSnapshot {
        url: HERO_URL.to_owned(),
        title: "Browsr Architecture".to_owned(),
        dom: sample_dom_nodes(),
        ..DevToolsSnapshot::default()
    });
    let interaction = UiInteractionState::settled_for(&state);
    (state, interaction)
}

fn build_devtools_emulation(theme: ThemeMode) -> (ShellState, UiInteractionState) {
    let mut state = build_base_state(theme);
    state.devtools.set_active_tab(DevToolsTab::Dom);
    state.devtools.device_emulation = true;
    state.devtools.styles_subtab = 1;
    state.devtools.apply_snapshot(DevToolsSnapshot {
        url: HERO_URL.to_owned(),
        title: "Browsr Architecture".to_owned(),
        dom: sample_dom_nodes(),
        ..DevToolsSnapshot::default()
    });
    let interaction = UiInteractionState::settled_for(&state);
    (state, interaction)
}
