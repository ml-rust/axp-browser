//! Data models, route metadata, row builders, and virtualization math for `browsr://` library pages.

use axp_browser_proto::DownloadState;

use crate::model::ShellState;
use crate::shell::icons::UiIcon;

/// All 15 library and management routes defined by the browser prototype.
pub const LIBRARY_ROUTES: &[(&str, &str)] = &[
    ("profiles", "Profiles"),
    ("spaces", "Spaces"),
    ("routes", "External link rules"),
    ("bookmarks", "Bookmarks"),
    ("history", "History"),
    ("downloads", "Downloads"),
    ("reading", "Reading list"),
    ("extensions", "Extensions"),
    ("passwords", "Passwords"),
    ("addresses", "Autofill"),
    ("sessions", "Saved sessions"),
    ("groups", "Tab groups"),
    ("tasks", "Browser task manager"),
    ("shortcuts", "Keyboard shortcuts"),
    ("about", "About & updates"),
];

/// A single row displayed inside a virtualized library or management view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LibraryRow {
    /// Stable identifier for this row within its route.
    pub key: String,
    /// Primary display title.
    pub title: String,
    /// Secondary metadata or destination label.
    pub subtitle: String,
    /// Target route or action identifier associated with the row.
    pub target_route: String,
    /// Real progress percentage (`0..=100`) for active downloads, when known.
    pub progress_pct: Option<u8>,
    /// Underlying entry identifier or 0-based index in `ShellState` for interactive actions.
    pub entry_id: Option<u64>,
}

/// Visible index window for a virtualized vertical list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VirtualSlice {
    /// Inclusive index of the first visible row.
    pub start: usize,
    /// Exclusive index past the last visible row.
    pub end: usize,
    /// Total number of rows in the backing dataset.
    pub total: usize,
    /// Vertical pixel offset into the first visible row at the top of the viewport.
    pub first_row_y_offset: u32,
}

pub(super) fn library_route_icon(route_id: &str) -> UiIcon {
    match route_id {
        "profiles" => UiIcon::Users,
        "spaces" => UiIcon::Layers,
        "routes" => UiIcon::ExternalLink,
        "bookmarks" => UiIcon::Star,
        "history" => UiIcon::Clock,
        "downloads" => UiIcon::Download,
        "reading" => UiIcon::BookOpen,
        "extensions" => UiIcon::Puzzle,
        "passwords" => UiIcon::Key,
        "addresses" => UiIcon::CreditCard,
        "sessions" => UiIcon::Folder,
        "groups" => UiIcon::Layers,
        "tasks" => UiIcon::Activity,
        "shortcuts" => UiIcon::Keyboard,
        "about" => UiIcon::Info,
        _ => UiIcon::Folder,
    }
}

pub(super) fn filter_placeholder(route_id: &str) -> &'static str {
    match route_id {
        "bookmarks" => "Search bookmarks",
        "history" => "Search history",
        "downloads" => "Search downloads",
        "extensions" => "Search extensions",
        "passwords" => "Search passwords",
        "shortcuts" => "Search shortcuts",
        _ => "Filter this list",
    }
}

pub(super) fn route_title(route_id: &str) -> &'static str {
    LIBRARY_ROUTES
        .iter()
        .find_map(|(id, title)| (*id == route_id).then_some(*title))
        .unwrap_or("Library")
}

/// Compute the visible slice for a virtualized list without any hard row cap.
///
/// Safely handles `total == 0`, `row_h == 0`, `viewport_h == 0`, and `scroll_y` past the end.
#[must_use]
pub fn compute_virtual_slice(
    total: usize,
    viewport_h: u32,
    row_h: u32,
    scroll_y: u32,
) -> VirtualSlice {
    if total == 0 || row_h == 0 || viewport_h == 0 {
        return VirtualSlice {
            start: 0,
            end: 0,
            total,
            first_row_y_offset: 0,
        };
    }
    let start = (scroll_y / row_h) as usize;
    if start >= total {
        return VirtualSlice {
            start: total,
            end: total,
            total,
            first_row_y_offset: 0,
        };
    }
    let first_row_y_offset = scroll_y % row_h;
    let span = u64::from(viewport_h).saturating_add(u64::from(first_row_y_offset));
    let visible = span.div_ceil(u64::from(row_h)) as usize;
    let end = start.saturating_add(visible).min(total);
    VirtualSlice {
        start,
        end,
        total,
        first_row_y_offset,
    }
}

/// Build live and prototype-backed rows for a library `route_id`, filtered case-insensitively.
#[must_use]
pub fn build_library_rows(route_id: &str, state: &ShellState, filter: &str) -> Vec<LibraryRow> {
    let mut rows = match route_id {
        "profiles" => profile_rows(state),
        "spaces" => space_rows(state),
        "routes" => external_route_rows(),
        "bookmarks" => bookmark_rows(state),
        "history" => history_rows(state),
        "downloads" => download_rows(state),
        "reading" => reading_rows(),
        "extensions" => extension_rows(state),
        "passwords" => password_rows(state),
        "addresses" => address_rows(),
        "sessions" => session_rows(state),
        "groups" => group_rows(state),
        "tasks" => task_rows(state),
        "shortcuts" => shortcut_rows(),
        "about" => about_rows(state),
        _ => Vec::new(),
    };

    let needle = filter.trim().to_ascii_lowercase();
    if !needle.is_empty() {
        rows.retain(|row| {
            row.title.to_ascii_lowercase().contains(&needle)
                || row.subtitle.to_ascii_lowercase().contains(&needle)
                || row.key.to_ascii_lowercase().contains(&needle)
        });
    }
    rows
}

fn make_row(
    key: impl Into<String>,
    title: impl Into<String>,
    subtitle: impl Into<String>,
    target: &str,
) -> LibraryRow {
    LibraryRow {
        key: key.into(),
        title: title.into(),
        subtitle: subtitle.into(),
        target_route: target.to_owned(),
        progress_pct: None,
        entry_id: None,
    }
}

fn profile_rows(state: &ShellState) -> Vec<LibraryRow> {
    let mut rows: Vec<LibraryRow> = state
        .profiles
        .iter()
        .enumerate()
        .map(|(idx, profile)| {
            let subtitle = if profile.meta.id == state.active_profile_id {
                format!("Current \u{00b7} {} spaces", profile.workspaces.len())
            } else {
                format!("{} spaces", profile.workspaces.len())
            };
            let target = if profile.meta.id == state.active_profile_id {
                "edit-profile".to_owned()
            } else {
                format!("profile{idx}")
            };
            LibraryRow {
                key: format!("profile:{}", profile.meta.id),
                title: profile.meta.display_name.clone(),
                subtitle,
                target_route: target,
                progress_pct: None,
                entry_id: Some(idx as u64),
            }
        })
        .collect();
    rows.push(make_row(
        "profile:create",
        "Create profile",
        "Add an isolated profile with separate spaces",
        "create-profile",
    ));
    rows
}

fn space_rows(state: &ShellState) -> Vec<LibraryRow> {
    let Some(profile) = state
        .profiles
        .iter()
        .find(|p| p.meta.id == state.active_profile_id)
    else {
        return Vec::new();
    };
    let mut rows: Vec<LibraryRow> = profile
        .workspaces
        .iter()
        .enumerate()
        .map(|(idx, ws)| {
            let target = if ws.id == profile.active_workspace_id {
                "edit-space".to_owned()
            } else {
                format!("space{idx}")
            };
            LibraryRow {
                key: format!("space:{}", ws.id),
                title: ws.name.clone(),
                subtitle: format!("{} tabs", ws.tabs.len()),
                target_route: target,
                progress_pct: None,
                entry_id: Some(idx as u64),
            }
        })
        .collect();
    rows.push(make_row(
        "space:create",
        "New space",
        "Create a workspace inside the active profile",
        "create-space",
    ));
    rows
}

fn external_route_rows() -> Vec<LibraryRow> {
    vec![
        make_row(
            "route:empty",
            "No custom link rules",
            "External links open in the active profile",
            "routing",
        ),
        make_row(
            "route:new",
            "New rule",
            "Route matching links to a profile",
            "add-rule",
        ),
    ]
}

fn bookmark_rows(state: &ShellState) -> Vec<LibraryRow> {
    state
        .bookmarks
        .iter()
        .enumerate()
        .map(|(idx, entry)| {
            let subtitle = match &entry.folder {
                Some(folder) if !folder.is_empty() => format!("{folder} \u{00b7} {}", entry.url),
                _ => entry.url.clone(),
            };
            LibraryRow {
                key: format!("bookmark:{idx}"),
                title: entry.title.clone(),
                subtitle,
                target_route: entry.url.clone(),
                progress_pct: None,
                entry_id: Some(idx as u64),
            }
        })
        .collect()
}

fn history_rows(state: &ShellState) -> Vec<LibraryRow> {
    state
        .history
        .iter()
        .enumerate()
        .map(|(idx, entry)| LibraryRow {
            key: format!("history:{idx}"),
            title: entry.title.clone(),
            subtitle: entry.url.clone(),
            target_route: entry.url.clone(),
            progress_pct: None,
            entry_id: Some(idx as u64),
        })
        .collect()
}

fn download_rows(state: &ShellState) -> Vec<LibraryRow> {
    state
        .downloads
        .iter()
        .map(|entry| {
            let progress = match entry.total_bytes {
                Some(total) if total > 0 => format!(
                    "{} \u{00b7} {} of {}",
                    entry.status,
                    format_bytes(entry.bytes_received),
                    format_bytes(total)
                ),
                _ => format!(
                    "{} \u{00b7} {}",
                    entry.status,
                    format_bytes(entry.bytes_received)
                ),
            };
            let target = match entry.state {
                DownloadState::InProgress | DownloadState::Queued => "download-progress",
                DownloadState::Paused => "download-paused",
                DownloadState::Failed { .. } | DownloadState::Canceled => "download-error",
                DownloadState::Completed => "file-info",
            };
            let progress_pct = entry
                .total_bytes
                .filter(|&t| t > 0)
                .map(|total| ((entry.bytes_received.min(total).saturating_mul(100)) / total) as u8);
            LibraryRow {
                key: format!("download:{}", entry.id),
                title: entry.filename.clone(),
                subtitle: progress,
                target_route: target.to_owned(),
                progress_pct,
                entry_id: Some(entry.id),
            }
        })
        .collect()
}

fn reading_rows() -> Vec<LibraryRow> {
    vec![make_row(
        "reading:empty",
        "Reading list is empty",
        "Save articles to read them later",
        "home",
    )]
}

fn extension_rows(state: &ShellState) -> Vec<LibraryRow> {
    state
        .extensions
        .iter()
        .enumerate()
        .map(|(idx, ext)| {
            let status = if ext.enabled { "Enabled" } else { "Disabled" };
            LibraryRow {
                key: format!("ext:{}", ext.id),
                title: ext.name.clone(),
                subtitle: format!("v{} \u{00b7} {status}", ext.version),
                target_route: "extension-detail".to_owned(),
                progress_pct: None,
                entry_id: Some(idx as u64),
            }
        })
        .collect()
}

fn password_rows(state: &ShellState) -> Vec<LibraryRow> {
    state
        .saved_logins
        .iter()
        .enumerate()
        .map(|(idx, login)| {
            make_row(
                format!("login:{idx}"),
                login.origin.clone(),
                login.username.clone(),
                "unlock",
            )
        })
        .collect()
}

fn address_rows() -> Vec<LibraryRow> {
    vec![
        make_row(
            "addr:empty",
            "No saved addresses",
            "Addresses you add are stored locally in this profile",
            "new-address",
        ),
        make_row(
            "addr:new",
            "New address",
            "Add an autofill profile",
            "new-address",
        ),
    ]
}

fn session_rows(state: &ShellState) -> Vec<LibraryRow> {
    let tab_count: usize = state
        .profiles
        .iter()
        .flat_map(|p| p.workspaces.iter())
        .map(|ws| ws.tabs.len())
        .sum();
    let profile_name = state
        .profiles
        .iter()
        .find(|p| p.meta.id == state.active_profile_id)
        .map_or("Default", |p| p.meta.display_name.as_str());
    vec![
        make_row(
            "session:current",
            "Current session",
            format!("{tab_count} tabs \u{00b7} {profile_name}"),
            "restore",
        ),
        make_row(
            "session:save",
            "Save current session",
            "Snapshot open tabs for later restore",
            "save-session",
        ),
    ]
}

fn group_rows(state: &ShellState) -> Vec<LibraryRow> {
    let mut rows: Vec<LibraryRow> = state
        .profiles
        .iter()
        .flat_map(|p| p.workspaces.iter())
        .map(|ws| {
            make_row(
                format!("group:{}", ws.id),
                ws.name.clone(),
                format!("{} tabs", ws.tabs.len()),
                "overview",
            )
        })
        .collect();
    rows.push(make_row(
        "group:create",
        "Group open tabs",
        "Organize open tabs into a workspace group",
        "create-group",
    ));
    rows
}

fn task_rows(state: &ShellState) -> Vec<LibraryRow> {
    let mut rows = vec![make_row(
        "task:browser",
        "Browser",
        "Shell process \u{00b7} Active",
        "process",
    )];
    for profile in &state.profiles {
        for ws in &profile.workspaces {
            for tab in &ws.tabs {
                let title = if tab.title.is_empty() {
                    tab.url.as_str()
                } else {
                    tab.title.as_str()
                };
                rows.push(LibraryRow {
                    key: format!("task:tab:{}", tab.tab_id),
                    title: title.to_owned(),
                    subtitle: format!("{} \u{00b7} {}", ws.name, tab.url),
                    target_route: "process".to_owned(),
                    progress_pct: None,
                    entry_id: Some(tab.tab_id),
                });
            }
        }
    }
    rows
}

fn shortcut_rows() -> Vec<LibraryRow> {
    vec![
        make_row("key:new-tab", "New tab", "Ctrl T", "edit-key"),
        make_row("key:copy-url", "Copy page URL", "Ctrl Shift C", "edit-key"),
        make_row("key:pin", "Toggle pin", "Ctrl D", "edit-key"),
        make_row("key:sidebar", "Toggle sidebar", "Ctrl Shift S", "edit-key"),
        make_row(
            "key:profile",
            "Switch profile",
            "Alt 1\u{2013}9",
            "edit-key",
        ),
        make_row("key:palette", "Command palette", "Ctrl K", "edit-key"),
    ]
}

fn about_rows(state: &ShellState) -> Vec<LibraryRow> {
    let update_subtitle = match &state.update_ready {
        Some((version, channel)) => format!("Update ready: {version} ({channel})"),
        None => "Preview build".to_owned(),
    };
    vec![
        make_row("about:version", "browsr", update_subtitle, "version"),
        make_row(
            "about:update",
            "Check for updates",
            "Verify latest release",
            "update",
        ),
        make_row(
            "about:licenses",
            "Open-source licences",
            "Third-party notices",
            "licenses",
        ),
        make_row(
            "about:notes",
            "Release notes",
            "What changed in this build",
            "version",
        ),
    ]
}

fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.1} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

/// Resolve the primary click [`super::actions::InternalHitTarget`] for a library row.
#[must_use]
pub(super) fn library_row_hit_target(
    route_id: &str,
    row: &LibraryRow,
) -> Option<super::actions::InternalHitTarget> {
    use super::actions::InternalHitTarget;
    match route_id {
        "bookmarks" | "history" if !row.target_route.is_empty() => {
            Some(InternalHitTarget::NavigateUrl {
                url: row.target_route.clone(),
                title: row.title.clone(),
            })
        }
        "downloads" => row.entry_id.map(|dl_id| {
            if row.target_route == "download-progress" {
                InternalHitTarget::PauseDownload(dl_id)
            } else if row.target_route == "download-paused" {
                InternalHitTarget::ResumeDownload(dl_id)
            } else if row.target_route == "download-error" {
                InternalHitTarget::RetryDownload(dl_id)
            } else {
                InternalHitTarget::OpenDownloadFolder(dl_id)
            }
        }),
        "profiles" if row.target_route.starts_with("profile") => row
            .entry_id
            .map(|idx| InternalHitTarget::SwitchProfile(idx as usize)),
        "spaces" if row.target_route.starts_with("space") => row
            .entry_id
            .map(|idx| InternalHitTarget::SwitchWorkspace(idx as usize)),
        "tasks" => row.entry_id.map(InternalHitTarget::CloseTab),
        "extensions" => row
            .entry_id
            .map(|id| InternalHitTarget::ToggleExtensionEnabled(id as usize)),
        _ => {
            if crate::dialog_specs::dialog_spec(&row.target_route).is_some() {
                Some(InternalHitTarget::OpenDialog(row.target_route.clone()))
            } else {
                let candidate = format!("browsr://{}", row.target_route);
                super::actions::is_internal_url(&candidate).then(|| {
                    InternalHitTarget::NavigateUrl {
                        url: candidate,
                        title: row.title.clone(),
                    }
                })
            }
        }
    }
}
