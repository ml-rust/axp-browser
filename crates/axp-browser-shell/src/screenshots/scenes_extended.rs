//! Deterministic extended dual-theme screenshot scenes for Phase 2–4 pages,
//! overlays, dialogs, exception surfaces, agent co-browsing, and DevTools.

use axp_browser_proto::{
    BOOKMARKS_URL, CRASHES_URL, CrashKind, CrashReport, DOWNLOADS_URL, DevToolsDomNode,
    DevToolsSnapshot, DownloadState, EXTENSIONS_URL, ExtensionEntry, HISTORY_URL, LayoutPreference,
    PASSWORDS_URL, REPORT_SITE_URL, ThemePreference, WELCOME_URL,
};

use crate::agent_sessions::ScopedGrant;
use crate::bookmarks::BookmarkEntry;
use crate::daily_data::{DownloadEntry, HistoryEntry, SavedLoginEntry};
use crate::devtools::DevToolsTab;
use crate::interaction::UiInteractionState;
use crate::model::{ShellState, SidebarMode, ThemeMode};
use crate::screenshots::spec::{FixtureKind, ShowcaseShot};

const PROVIDERS_URL: &str = "browsr://providers";
const SHORTCUTS_URL: &str = "browsr://shortcuts";
const OFFLINE_URL: &str = "browsr://offline";

const HERO_URL: &str = "https://docs.browsr.dev/architecture";

const BOOKMARKS_TABS: &[(u64, &str, &str)] = &[
    (1, "Browsr Architecture", HERO_URL),
    (2, "Bookmarks", BOOKMARKS_URL),
];

const HISTORY_TABS: &[(u64, &str, &str)] = &[
    (1, "Browsr Architecture", HERO_URL),
    (2, "History", HISTORY_URL),
];

const DOWNLOADS_TABS: &[(u64, &str, &str)] = &[
    (1, "Browsr Architecture", HERO_URL),
    (2, "Downloads", DOWNLOADS_URL),
];

const EXTENSIONS_TABS: &[(u64, &str, &str)] = &[
    (1, "Browsr Architecture", HERO_URL),
    (2, "Extensions", EXTENSIONS_URL),
];

const PROVIDERS_TABS: &[(u64, &str, &str)] = &[
    (1, "Browsr Architecture", HERO_URL),
    (2, "Optional AI", PROVIDERS_URL),
];

const SHORTCUTS_TABS: &[(u64, &str, &str)] = &[
    (1, "Browsr Architecture", HERO_URL),
    (2, "Keyboard Shortcuts", SHORTCUTS_URL),
];

const WELCOME_TABS: &[(u64, &str, &str)] = &[(1, "Welcome", WELCOME_URL)];

const HERO_TABS: &[(u64, &str, &str)] = &[
    (1, "Browsr Architecture", HERO_URL),
    (
        2,
        "AXP 1.0 Specification",
        "https://spec.browsr.dev/axp/1.0",
    ),
    (3, "Renderer Benchmarks", "https://perf.browsr.dev/nightly"),
];

const OFFLINE_TABS: &[(u64, &str, &str)] = &[
    (1, "Browsr Architecture", HERO_URL),
    (2, "Offline", OFFLINE_URL),
];

const PASSWORDS_TABS: &[(u64, &str, &str)] = &[
    (1, "Browsr Architecture", HERO_URL),
    (2, "Passwords", PASSWORDS_URL),
];

const CRASHES_TABS: &[(u64, &str, &str)] = &[
    (1, "Browsr Architecture", HERO_URL),
    (2, "Crash Reports", CRASHES_URL),
];

const REPORT_TABS: &[(u64, &str, &str)] = &[
    (1, "Browsr Architecture", HERO_URL),
    (2, "Report Broken Site", REPORT_SITE_URL),
];

/// Return the extended dual-theme screenshot definitions.
#[must_use]
pub fn extended_page_shots() -> Vec<ShowcaseShot> {
    let mut shots = library_and_settings_shots();
    shots.extend(overlay_and_tool_shots());
    shots.extend(coverage_expansion_shots());
    shots.extend(super::scenes_surfaces::surface_shots());
    shots.extend(super::scenes_devtools::devtools_studio_shots());
    shots
}

fn coverage_expansion_shots() -> Vec<ShowcaseShot> {
    vec![
        ShowcaseShot {
            slug: "library-passwords",
            title: "Passwords Manager",
            alt: "Browsr passwords manager displaying saved sign-in metadata",
            fixture: FixtureKind::None,
            min_viewport_area_ratio: 0.65,
            min_web_pane_fidelity: 0.90,
            audit_redaction: false,
            builder: build_library_passwords,
        },
        ShowcaseShot {
            slug: "diagnostics-crashes",
            title: "Crash Reports",
            alt: "Browsr local crash reports diagnostics page listing recorded failures",
            fixture: FixtureKind::None,
            min_viewport_area_ratio: 0.65,
            min_web_pane_fidelity: 0.90,
            audit_redaction: false,
            builder: build_diagnostics_crashes,
        },
        ShowcaseShot {
            slug: "diagnostics-report",
            title: "Report Broken Site",
            alt: "Browsr broken site report diagnostics page with issue categories",
            fixture: FixtureKind::None,
            min_viewport_area_ratio: 0.65,
            min_web_pane_fidelity: 0.90,
            audit_redaction: false,
            builder: build_diagnostics_report,
        },
        ShowcaseShot {
            slug: "workspace-top-tabs",
            title: "Top Tabs Workspace",
            alt: "Browsr desktop shell using horizontal top-tab layout over the editorial hero page",
            fixture: FixtureKind::HeroEditorial,
            min_viewport_area_ratio: 0.65,
            min_web_pane_fidelity: 0.90,
            audit_redaction: false,
            builder: build_workspace_top_tabs,
        },
        ShowcaseShot {
            slug: "dialog-agent-approve",
            title: "Agent Approval Dialog",
            alt: "Browsr modal agent approval dialog requiring explicit confirmation before action submission",
            fixture: FixtureKind::HeroEditorial,
            min_viewport_area_ratio: 0.65,
            min_web_pane_fidelity: 0.0,
            audit_redaction: false,
            builder: build_dialog_agent_approve,
        },
    ]
}

fn library_and_settings_shots() -> Vec<ShowcaseShot> {
    vec![
        ShowcaseShot {
            slug: "library-bookmarks",
            title: "Bookmarks Library",
            alt: "Browsr bookmarks manager displaying saved architecture and specification links",
            fixture: FixtureKind::None,
            min_viewport_area_ratio: 0.65,
            min_web_pane_fidelity: 0.90,
            audit_redaction: false,
            builder: build_library_bookmarks,
        },
        ShowcaseShot {
            slug: "library-history",
            title: "Browsing History",
            alt: "Browsr local browsing history list with recent visited pages",
            fixture: FixtureKind::None,
            min_viewport_area_ratio: 0.65,
            min_web_pane_fidelity: 0.90,
            audit_redaction: false,
            builder: build_library_history,
        },
        ShowcaseShot {
            slug: "library-downloads",
            title: "Downloads Manager",
            alt: "Browsr downloads manager showing completed and in-progress file transfers",
            fixture: FixtureKind::None,
            min_viewport_area_ratio: 0.65,
            min_web_pane_fidelity: 0.90,
            audit_redaction: false,
            builder: build_library_downloads,
        },
        ShowcaseShot {
            slug: "library-extensions",
            title: "Extensions Manager",
            alt: "Browsr extensions manager listing installed add-ons and permissions",
            fixture: FixtureKind::None,
            min_viewport_area_ratio: 0.65,
            min_web_pane_fidelity: 0.90,
            audit_redaction: false,
            builder: build_library_extensions,
        },
        ShowcaseShot {
            slug: "settings-providers",
            title: "Optional AI Providers",
            alt: "Browsr settings page for optional AI provider configuration",
            fixture: FixtureKind::None,
            min_viewport_area_ratio: 0.65,
            min_web_pane_fidelity: 0.90,
            audit_redaction: false,
            builder: build_settings_providers,
        },
        ShowcaseShot {
            slug: "settings-shortcuts",
            title: "Keyboard Shortcuts",
            alt: "Browsr keyboard shortcuts reference page",
            fixture: FixtureKind::None,
            min_viewport_area_ratio: 0.65,
            min_web_pane_fidelity: 0.90,
            audit_redaction: false,
            builder: build_settings_shortcuts,
        },
    ]
}

fn overlay_and_tool_shots() -> Vec<ShowcaseShot> {
    vec![
        ShowcaseShot {
            slug: "onboarding-welcome",
            title: "Onboarding Welcome",
            alt: "Browsr first-launch welcome onboarding screen",
            fixture: FixtureKind::None,
            min_viewport_area_ratio: 0.65,
            min_web_pane_fidelity: 0.90,
            audit_redaction: false,
            builder: build_onboarding_welcome,
        },
        ShowcaseShot {
            slug: "popover-main-menu",
            title: "Main Menu Popover",
            alt: "Browsr main browser menu popover opened over the editorial hero page",
            fixture: FixtureKind::HeroEditorial,
            min_viewport_area_ratio: 0.65,
            min_web_pane_fidelity: 0.20,
            audit_redaction: false,
            builder: build_popover_main_menu,
        },
        ShowcaseShot {
            slug: "dialog-clear-data",
            title: "Clear Browsing Data Dialog",
            alt: "Browsr modal confirmation dialog for clearing browsing data",
            fixture: FixtureKind::HeroEditorial,
            min_viewport_area_ratio: 0.65,
            min_web_pane_fidelity: 0.0,
            audit_redaction: false,
            builder: build_dialog_clear_data,
        },
        ShowcaseShot {
            slug: "exception-offline",
            title: "Offline Exception & Undo Toast",
            alt: "Browsr offline exception route accompanied by an active undo toast notification",
            fixture: FixtureKind::None,
            min_viewport_area_ratio: 0.65,
            min_web_pane_fidelity: 0.90,
            audit_redaction: false,
            builder: build_exception_offline,
        },
        ShowcaseShot {
            slug: "agent-cobrowsing",
            title: "Agent Co-Browsing Banner",
            alt: "Browsr workspace displaying the active agent co-browsing takeover banner over the hero page",
            fixture: FixtureKind::HeroEditorial,
            min_viewport_area_ratio: 0.65,
            min_web_pane_fidelity: 0.90,
            audit_redaction: false,
            builder: build_agent_cobrowsing,
        },
        ShowcaseShot {
            slug: "devtools-elements",
            title: "DevTools Elements Panel",
            alt: "Browsr docked DevTools showing the Elements DOM tree below the editorial hero page",
            fixture: FixtureKind::HeroEditorial,
            min_viewport_area_ratio: 0.45,
            min_web_pane_fidelity: 0.70,
            audit_redaction: false,
            builder: build_devtools_elements,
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

fn build_library_bookmarks(theme: ThemeMode) -> (ShellState, UiInteractionState) {
    let mut state = build_base_state(theme, BOOKMARKS_TABS, 2);
    state.bookmarks = vec![
        BookmarkEntry {
            title: "Browsr Architecture".to_owned(),
            url: HERO_URL.to_owned(),
            folder: Some("Engineering".to_owned()),
        },
        BookmarkEntry {
            title: "AXP 1.0 Specification".to_owned(),
            url: "https://spec.browsr.dev/axp/1.0".to_owned(),
            folder: Some("Specs".to_owned()),
        },
        BookmarkEntry {
            title: "Renderer Benchmarks".to_owned(),
            url: "https://perf.browsr.dev/nightly".to_owned(),
            folder: Some("Performance".to_owned()),
        },
    ];
    let interaction = UiInteractionState::settled_for(&state);
    (state, interaction)
}

fn build_library_history(theme: ThemeMode) -> (ShellState, UiInteractionState) {
    let mut state = build_base_state(theme, HISTORY_TABS, 2);
    state.history = vec![
        HistoryEntry {
            title: "Browsr Architecture".to_owned(),
            url: HERO_URL.to_owned(),
            visited_at_secs: 1_766_534_400,
        },
        HistoryEntry {
            title: "AXP 1.0 Specification".to_owned(),
            url: "https://spec.browsr.dev/axp/1.0".to_owned(),
            visited_at_secs: 1_766_534_100,
        },
        HistoryEntry {
            title: "Release Notes · v0.4".to_owned(),
            url: "https://browsr.dev/releases/0.4".to_owned(),
            visited_at_secs: 1_766_533_800,
        },
    ];
    let interaction = UiInteractionState::settled_for(&state);
    (state, interaction)
}

fn build_library_downloads(theme: ThemeMode) -> (ShellState, UiInteractionState) {
    let mut state = build_base_state(theme, DOWNLOADS_TABS, 2);
    state.downloads = vec![
        DownloadEntry {
            id: 1,
            filename: "axp-spec-1.0.pdf".to_owned(),
            dest_path: "/home/user/Downloads/axp-spec-1.0.pdf".to_owned(),
            url: "https://spec.browsr.dev/axp/1.0/axp-spec-1.0.pdf".to_owned(),
            status: "Complete".to_owned(),
            bytes_received: 2_480_128,
            total_bytes: Some(2_480_128),
            speed_bps: 0,
            state: DownloadState::Completed,
        },
        DownloadEntry {
            id: 2,
            filename: "nightly-benchmarks.json".to_owned(),
            dest_path: "/home/user/Downloads/nightly-benchmarks.json".to_owned(),
            url: "https://perf.browsr.dev/nightly/benchmarks.json".to_owned(),
            status: "In Progress".to_owned(),
            bytes_received: 640_000,
            total_bytes: Some(1_280_000),
            speed_bps: 128_000,
            state: DownloadState::InProgress,
        },
    ];
    let interaction = UiInteractionState::settled_for(&state);
    (state, interaction)
}

fn build_library_extensions(theme: ThemeMode) -> (ShellState, UiInteractionState) {
    let mut state = build_base_state(theme, EXTENSIONS_TABS, 2);
    state.extensions = vec![
        ExtensionEntry {
            id: "tracker-guard".to_owned(),
            name: "Tracker Guard".to_owned(),
            version: "1.4.2".to_owned(),
            enabled: true,
            permissions: vec!["declarativeNetRequest".to_owned(), "storage".to_owned()],
        },
        ExtensionEntry {
            id: "reader-mode".to_owned(),
            name: "Reader Mode".to_owned(),
            version: "0.9.0".to_owned(),
            enabled: true,
            permissions: vec!["activeTab".to_owned()],
        },
    ];
    let interaction = UiInteractionState::settled_for(&state);
    (state, interaction)
}

fn build_settings_providers(theme: ThemeMode) -> (ShellState, UiInteractionState) {
    let state = build_base_state(theme, PROVIDERS_TABS, 2);
    let interaction = UiInteractionState::settled_for(&state);
    (state, interaction)
}

fn build_settings_shortcuts(theme: ThemeMode) -> (ShellState, UiInteractionState) {
    let state = build_base_state(theme, SHORTCUTS_TABS, 2);
    let interaction = UiInteractionState::settled_for(&state);
    (state, interaction)
}

fn build_onboarding_welcome(theme: ThemeMode) -> (ShellState, UiInteractionState) {
    let mut state = build_base_state(theme, WELCOME_TABS, 1);
    state.settings.onboarding_completed = false;
    let interaction = UiInteractionState::settled_for(&state);
    (state, interaction)
}

fn build_popover_main_menu(theme: ThemeMode) -> (ShellState, UiInteractionState) {
    let mut state = build_base_state(theme, HERO_TABS, 1);
    state.popovers.open("menu");
    let interaction = UiInteractionState::settled_for(&state);
    (state, interaction)
}

fn build_dialog_clear_data(theme: ThemeMode) -> (ShellState, UiInteractionState) {
    let mut state = build_base_state(theme, HERO_TABS, 1);
    state.modal_dialog.open("clear");
    let interaction = UiInteractionState::settled_for(&state);
    (state, interaction)
}

fn build_exception_offline(theme: ThemeMode) -> (ShellState, UiInteractionState) {
    let mut state = build_base_state(theme, OFFLINE_TABS, 2);
    state.toasts.push_undo("Tab closed", "undo-close-tab");
    let interaction = UiInteractionState::settled_for(&state);
    (state, interaction)
}

fn build_library_passwords(theme: ThemeMode) -> (ShellState, UiInteractionState) {
    let mut state = build_base_state(theme, PASSWORDS_TABS, 2);
    state.saved_logins = vec![
        SavedLoginEntry {
            origin: "https://docs.browsr.dev".to_owned(),
            username: "engineer@browsr.dev".to_owned(),
        },
        SavedLoginEntry {
            origin: "https://git.browsr.dev".to_owned(),
            username: "maintainer@browsr.dev".to_owned(),
        },
    ];
    let interaction = UiInteractionState::settled_for(&state);
    (state, interaction)
}

fn build_diagnostics_crashes(theme: ThemeMode) -> (ShellState, UiInteractionState) {
    let mut state = build_base_state(theme, CRASHES_TABS, 2);
    state.crash_reports = vec![
        CrashReport {
            report_id: "crash-001".to_owned(),
            timestamp_ms: 1_766_534_400_000,
            kind: CrashKind::RendererExit {
                exit_code: None,
                signal: Some(11),
            },
            app_version: "0.4.0".to_owned(),
            message: "Renderer exited unexpectedly while decoding image".to_owned(),
            renderer_slot: Some(3),
            sanitized_url: Some("https://perf.browsr.dev/nightly".to_owned()),
        },
        CrashReport {
            report_id: "crash-002".to_owned(),
            timestamp_ms: 1_766_533_200_000,
            kind: CrashKind::RendererHang {
                unresponsive_ms: 8_400,
            },
            app_version: "0.4.0".to_owned(),
            message: "Main frame unresponsive beyond watchdog limit".to_owned(),
            renderer_slot: Some(5),
            sanitized_url: Some("https://spec.browsr.dev/axp/1.0".to_owned()),
        },
    ];
    let interaction = UiInteractionState::settled_for(&state);
    (state, interaction)
}

fn build_diagnostics_report(theme: ThemeMode) -> (ShellState, UiInteractionState) {
    let state = build_base_state(theme, REPORT_TABS, 2);
    let interaction = UiInteractionState::settled_for(&state);
    (state, interaction)
}

fn build_workspace_top_tabs(theme: ThemeMode) -> (ShellState, UiInteractionState) {
    let mut state = build_base_state(theme, HERO_TABS, 1);
    state.settings.layout = LayoutPreference::TabsOnTop;
    state.sync_from_settings();
    state.sidebar_mode = SidebarMode::TopTabStrip;
    let interaction = UiInteractionState::settled_for(&state);
    (state, interaction)
}

fn build_dialog_agent_approve(theme: ThemeMode) -> (ShellState, UiInteractionState) {
    let mut state = build_base_state(theme, HERO_TABS, 1);
    state.modal_dialog.open("approve");
    let interaction = UiInteractionState::settled_for(&state);
    (state, interaction)
}

fn build_agent_cobrowsing(theme: ThemeMode) -> (ShellState, UiInteractionState) {
    let mut state = build_base_state(theme, HERO_TABS, 1);
    state.agent_sessions.start_session(101);
    let generation = state.agent_sessions.generation();
    state.agent_sessions.grant(ScopedGrant {
        action: "read_page".to_owned(),
        profile_id: "personal".to_owned(),
        space_id: "default".to_owned(),
        tab_id: 1,
        origin: "https://docs.browsr.dev".to_owned(),
        session_id: 101,
        generation,
        allow_once: false,
    });
    if let Some(ws) = state.active_workspace_mut()
        && let Some(tab) = ws.tabs.iter_mut().find(|t| t.tab_id == 1)
    {
        tab.agent_active = true;
    }
    let interaction = UiInteractionState::settled_for(&state);
    (state, interaction)
}

fn build_devtools_elements(theme: ThemeMode) -> (ShellState, UiInteractionState) {
    let mut state = build_base_state(theme, HERO_TABS, 1);
    state.devtools.open = true;
    state.devtools.set_active_tab(DevToolsTab::Dom);
    state.devtools.apply_snapshot(DevToolsSnapshot {
        url: HERO_URL.to_owned(),
        title: "Browsr Architecture".to_owned(),
        dom: vec![
            DevToolsDomNode {
                node_id: 1,
                tag: "html".to_owned(),
                text_preview: "lang=\"en\"".to_owned(),
                depth: 0,
            },
            DevToolsDomNode {
                node_id: 2,
                tag: "body".to_owned(),
                text_preview: String::new(),
                depth: 1,
            },
            DevToolsDomNode {
                node_id: 3,
                tag: "div".to_owned(),
                text_preview: "class=\"page\"".to_owned(),
                depth: 2,
            },
            DevToolsDomNode {
                node_id: 4,
                tag: "h1".to_owned(),
                text_preview: "Process-isolated rendering".to_owned(),
                depth: 3,
            },
        ],
        ..DevToolsSnapshot::default()
    });
    let interaction = UiInteractionState::settled_for(&state);
    (state, interaction)
}
