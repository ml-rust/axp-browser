//! Deterministic P0-A showcase scene builders for dual-theme shell screenshots.

use axp_browser_proto::{
    AutoplayPolicy, LayoutPreference, SettingsCategory, ShieldMode, ThemePreference,
};

use crate::interaction::UiInteractionState;
use crate::internal_pages::{SYNC_SETTINGS_URL, SyncBackendOption, SyncSettingsUiState};
use crate::model::{ShellState, SidebarMode, SplitAxis, SplitNode, ThemeMode};
use crate::screenshots::spec::{FixtureKind, ShowcaseShot};

const HERO_TABS: &[(u64, &str, &str)] = &[
    (
        1,
        "Browsr Architecture",
        "https://docs.browsr.dev/architecture",
    ),
    (
        2,
        "AXP 1.0 Specification",
        "https://spec.browsr.dev/axp/1.0",
    ),
    (3, "Renderer Benchmarks", "https://perf.browsr.dev/nightly"),
    (4, "Release Notes · v0.4", "https://browsr.dev/releases/0.4"),
];

const SPLIT_TABS: &[(u64, &str, &str)] = &[
    (1, "Engine Pipeline", "https://docs.browsr.dev/pipeline"),
    (2, "Live Telemetry", "https://perf.browsr.dev/telemetry"),
    (3, "Security Model", "https://docs.browsr.dev/security"),
];

const SETTINGS_TABS: &[(u64, &str, &str)] = &[
    (
        1,
        "Browsr Architecture",
        "https://docs.browsr.dev/architecture",
    ),
    (2, "Privacy & Security", "browsr://privacy"),
];

const SYNC_TABS: &[(u64, &str, &str)] = &[
    (
        1,
        "Browsr Architecture",
        "https://docs.browsr.dev/architecture",
    ),
    (2, "Sync Settings", SYNC_SETTINGS_URL),
];

/// Return the four P0-A dual-theme showcase screenshot definitions.
#[must_use]
pub fn showcase_shots() -> Vec<ShowcaseShot> {
    vec![
        ShowcaseShot {
            slug: "workspace-hero",
            title: "Workspace Hero",
            alt: "Browsr desktop shell with expanded vertical sidebar, four workspace tabs, and an editorial web viewport",
            fixture: FixtureKind::HeroEditorial,
            min_viewport_area_ratio: 0.65,
            min_web_pane_fidelity: 0.90,
            audit_redaction: false,
            builder: build_workspace_hero,
        },
        ShowcaseShot {
            slug: "split-view-sidebar",
            title: "Split View Sidebar",
            alt: "Browsr desktop shell displaying two side-by-side split-view panes beside the vertical tab sidebar",
            fixture: FixtureKind::SplitWorkspace,
            min_viewport_area_ratio: 0.65,
            min_web_pane_fidelity: 0.90,
            audit_redaction: false,
            builder: build_split_view_sidebar,
        },
        ShowcaseShot {
            slug: "settings-privacy",
            title: "Privacy & Security Settings",
            alt: "Browsr internal privacy and security settings panel with redacted sensitive chrome controls",
            fixture: FixtureKind::None,
            min_viewport_area_ratio: 0.65,
            min_web_pane_fidelity: 0.90,
            audit_redaction: false,
            builder: build_settings_privacy,
        },
        ShowcaseShot {
            slug: "sync-e2e",
            title: "End-to-End Encrypted Sync",
            alt: "Browsr account-free end-to-end encrypted sync settings panel showing active WebDAV status",
            fixture: FixtureKind::None,
            min_viewport_area_ratio: 0.65,
            min_web_pane_fidelity: 0.90,
            audit_redaction: false,
            builder: build_sync_e2e,
        },
    ]
}

fn theme_preference(theme: ThemeMode) -> ThemePreference {
    match theme {
        ThemeMode::Light => ThemePreference::Light,
        ThemeMode::Dark | ThemeMode::System => ThemePreference::Dark,
    }
}

fn build_base_state(
    theme: ThemeMode,
    tabs: &[(u64, &str, &str)],
    active_tab_id: u64,
) -> ShellState {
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

    let tab_tuples: Vec<(u64, String, String)> = tabs
        .iter()
        .map(|(id, title, url)| (*id, (*title).to_owned(), (*url).to_owned()))
        .collect();
    state.apply_host_tab_sync(&tab_tuples, Some(active_tab_id));
    state
}

fn build_workspace_hero(theme: ThemeMode) -> (ShellState, UiInteractionState) {
    let state = build_base_state(theme, HERO_TABS, 1);
    let interaction = UiInteractionState::settled_for(&state);
    (state, interaction)
}

fn build_split_view_sidebar(theme: ThemeMode) -> (ShellState, UiInteractionState) {
    let mut state = build_base_state(theme, SPLIT_TABS, 1);
    if let Some(ws) = state.active_workspace_mut() {
        ws.split_layout = Some(SplitNode::Split {
            axis: SplitAxis::Horizontal,
            ratio: 0.5,
            first: Box::new(SplitNode::Leaf { tab_id: 1 }),
            second: Box::new(SplitNode::Leaf { tab_id: 2 }),
        });
    }
    let interaction = UiInteractionState::settled_for(&state);
    (state, interaction)
}

fn build_settings_privacy(theme: ThemeMode) -> (ShellState, UiInteractionState) {
    let mut state = build_base_state(theme, SETTINGS_TABS, 2);
    state.active_settings_category = SettingsCategory::PrivacySecurity;
    state.settings.content_blocking.shield_mode = ShieldMode::Strict;
    state.settings.search_suggestions = false;
    state.settings.check_for_updates = false;
    state.settings.autoplay_policy = AutoplayPolicy::BlockAll;
    let interaction = UiInteractionState::settled_for(&state);
    (state, interaction)
}

fn build_sync_e2e(theme: ThemeMode) -> (ShellState, UiInteractionState) {
    let mut state = build_base_state(theme, SYNC_TABS, 2);
    state.active_settings_category = SettingsCategory::Sync;
    state.sync_ui = SyncSettingsUiState {
        enabled: true,
        backend: SyncBackendOption::WebDav,
        status_text: "Encrypted · Last synced 2m ago · 4 devices".to_owned(),
        sync_now_count: 14,
    };
    let interaction = UiInteractionState::settled_for(&state);
    (state, interaction)
}
