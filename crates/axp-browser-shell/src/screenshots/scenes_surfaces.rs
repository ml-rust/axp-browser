//! Deterministic dual-theme screenshot scenes covering interactive shell
//! surfaces: command palette, omnibox autocomplete, find bar, switcher
//! popovers, permission prompt, new-tab home, and compact rail layout.

use axp_browser_proto::{LayoutPreference, PermissionKind, ThemePreference};

use crate::bookmarks::BookmarkEntry;
use crate::daily_data::HistoryEntry;
use crate::interaction::UiInteractionState;
use crate::model::{ShellState, SidebarMode, ThemeMode};
use crate::screenshots::spec::{FixtureKind, ShowcaseShot};
use crate::shell::permissions::PendingPermissionPrompt;

const HERO_URL: &str = "https://docs.browsr.dev/architecture";
const HOME_URL: &str = "browsr://home";

const HERO_TABS: &[(u64, &str, &str)] = &[
    (1, "Browsr Architecture", HERO_URL),
    (
        2,
        "AXP 1.0 Specification",
        "https://spec.browsr.dev/axp/1.0",
    ),
    (3, "Renderer Benchmarks", "https://perf.browsr.dev/nightly"),
];

const HOME_TABS: &[(u64, &str, &str)] = &[(1, "New Tab", HOME_URL)];

/// Return the eight interactive-surface dual-theme screenshot definitions.
#[must_use]
pub(super) fn surface_shots() -> Vec<ShowcaseShot> {
    vec![
        ShowcaseShot {
            slug: "command-palette",
            title: "Command Palette",
            alt: "Browsr command palette overlay filtered over the editorial hero page",
            fixture: FixtureKind::HeroEditorial,
            min_viewport_area_ratio: 0.65,
            min_web_pane_fidelity: 0.20,
            audit_redaction: false,
            builder: build_command_palette,
        },
        ShowcaseShot {
            slug: "omnibox-autocomplete",
            title: "Omnibox Autocomplete",
            alt: "Browsr omnibox dropdown displaying bookmark and history suggestions",
            fixture: FixtureKind::HeroEditorial,
            min_viewport_area_ratio: 0.65,
            min_web_pane_fidelity: 0.20,
            audit_redaction: false,
            builder: build_omnibox_autocomplete,
        },
        ShowcaseShot {
            slug: "find-in-page",
            title: "Find in Page Bar",
            alt: "Browsr in-page find bar showing active match count over the editorial hero page",
            fixture: FixtureKind::HeroEditorial,
            min_viewport_area_ratio: 0.65,
            min_web_pane_fidelity: 0.40,
            audit_redaction: false,
            builder: build_find_in_page,
        },
        ShowcaseShot {
            slug: "popover-space-switcher",
            title: "Space Switcher Popover",
            alt: "Browsr space switcher popover opened over the editorial hero page",
            fixture: FixtureKind::HeroEditorial,
            min_viewport_area_ratio: 0.65,
            min_web_pane_fidelity: 0.20,
            audit_redaction: false,
            builder: build_popover_space_switcher,
        },
        ShowcaseShot {
            slug: "popover-profile-switcher",
            title: "Profile Switcher Popover",
            alt: "Browsr profile switcher popover opened over the editorial hero page",
            fixture: FixtureKind::HeroEditorial,
            min_viewport_area_ratio: 0.65,
            min_web_pane_fidelity: 0.20,
            audit_redaction: false,
            builder: build_popover_profile_switcher,
        },
        ShowcaseShot {
            slug: "permission-prompt",
            title: "Site Permission Prompt",
            alt: "Browsr anchored site permission prompt card requesting camera access over the editorial hero page",
            fixture: FixtureKind::HeroEditorial,
            min_viewport_area_ratio: 0.65,
            min_web_pane_fidelity: 0.40,
            audit_redaction: false,
            builder: build_permission_prompt,
        },
        ShowcaseShot {
            slug: "new-tab-home",
            title: "New Tab Home",
            alt: "Browsr new tab home view with quick-access workspace surface",
            fixture: FixtureKind::None,
            min_viewport_area_ratio: 0.65,
            min_web_pane_fidelity: 0.90,
            audit_redaction: false,
            builder: build_new_tab_home,
        },
        ShowcaseShot {
            slug: "responsive-compact",
            title: "Compact Sidebar Rail",
            alt: "Browsr collapsed compact icon rail beside the editorial hero page",
            fixture: FixtureKind::HeroEditorial,
            min_viewport_area_ratio: 0.65,
            min_web_pane_fidelity: 0.90,
            audit_redaction: false,
            builder: build_responsive_compact,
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

fn build_command_palette(theme: ThemeMode) -> (ShellState, UiInteractionState) {
    let mut state = build_base_state(theme, HERO_TABS, 1);
    state.command_palette.open = true;
    state.command_palette.query = String::new();
    state.command_palette.selected_index = 0;
    let interaction = UiInteractionState::settled_for(&state);
    (state, interaction)
}

fn build_omnibox_autocomplete(theme: ThemeMode) -> (ShellState, UiInteractionState) {
    let mut state = build_base_state(theme, HERO_TABS, 1);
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
    ];
    state.history = vec![
        HistoryEntry {
            title: "Renderer Benchmarks".to_owned(),
            url: "https://perf.browsr.dev/nightly".to_owned(),
            visited_at_secs: 1_766_534_400,
        },
        HistoryEntry {
            title: "Release Notes · v0.4".to_owned(),
            url: "https://browsr.dev/releases/0.4".to_owned(),
            visited_at_secs: 1_766_534_100,
        },
    ];
    state.omnibox.focused = true;
    state.omnibox.text = "browsr".to_owned();
    let interaction = UiInteractionState::settled_for(&state);
    (state, interaction)
}

fn build_find_in_page(theme: ThemeMode) -> (ShellState, UiInteractionState) {
    let mut state = build_base_state(theme, HERO_TABS, 1);
    state.find_bar.open = true;
    state.find_bar.query = "rendering".to_owned();
    state.find_bar.active_match = 1;
    state.find_bar.match_count = 5;
    let interaction = UiInteractionState::settled_for(&state);
    (state, interaction)
}

fn build_popover_space_switcher(theme: ThemeMode) -> (ShellState, UiInteractionState) {
    let mut state = build_base_state(theme, HERO_TABS, 1);
    state.popovers.open("space");
    let interaction = UiInteractionState::settled_for(&state);
    (state, interaction)
}

fn build_popover_profile_switcher(theme: ThemeMode) -> (ShellState, UiInteractionState) {
    let mut state = build_base_state(theme, HERO_TABS, 1);
    state.popovers.open("profile");
    let interaction = UiInteractionState::settled_for(&state);
    (state, interaction)
}

fn build_permission_prompt(theme: ThemeMode) -> (ShellState, UiInteractionState) {
    let mut state = build_base_state(theme, HERO_TABS, 1);
    state.permissions.push(PendingPermissionPrompt {
        request_id: "shot-perm-1".to_owned(),
        tab_id: 1,
        origin: "https://docs.browsr.dev".to_owned(),
        top_site: "https://docs.browsr.dev".to_owned(),
        kind: PermissionKind::Camera,
        shown_at_ms: 0,
    });
    let interaction = UiInteractionState::settled_for(&state);
    (state, interaction)
}

fn build_new_tab_home(theme: ThemeMode) -> (ShellState, UiInteractionState) {
    let state = build_base_state(theme, HOME_TABS, 1);
    let interaction = UiInteractionState::settled_for(&state);
    (state, interaction)
}

fn build_responsive_compact(theme: ThemeMode) -> (ShellState, UiInteractionState) {
    let mut state = build_base_state(theme, HERO_TABS, 1);
    state.sidebar_mode = SidebarMode::VerticalCompact;
    let interaction = UiInteractionState::settled_for(&state);
    (state, interaction)
}
