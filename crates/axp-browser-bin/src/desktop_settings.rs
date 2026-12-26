//! Authoritative desktop settings normalization, per-tab zoom, and split-pane state.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use axp_browser_host::{BrowserServerState, EngineAdapter};
use axp_browser_proto::{
    AutoplayPolicy, BrowserSettings, FilterListKind, LayoutPreference, SearchEngine,
    ShellControlCommand, ShieldMode, ThemePreference, WELCOME_URL,
};
use serde_json::{Value, json};

/// Default home page URL opened once onboarding has been completed.
pub(crate) const HOME_URL: &str = "browsr://home";

/// Return `true` if `command` is whitelisted for the privileged desktop shell control channel.
pub(crate) fn is_allowed_desktop_control_command(command: &ShellControlCommand) -> bool {
    matches!(
        command,
        ShellControlCommand::TakeOver { .. }
            | ShellControlCommand::ResumeAgent { .. }
            | ShellControlCommand::SwitchWorkspace { .. }
            | ShellControlCommand::Navigate { .. }
            | ShellControlCommand::Back { .. }
            | ShellControlCommand::Forward { .. }
            | ShellControlCommand::Reload { .. }
            | ShellControlCommand::CreateTab { .. }
            | ShellControlCommand::CloseTab { .. }
            | ShellControlCommand::ActivateTab { .. }
            | ShellControlCommand::ApprovePermission { .. }
            | ShellControlCommand::SetSitePermission { .. }
            | ShellControlCommand::RevokePermission { .. }
            | ShellControlCommand::ClearPermissions
            | ShellControlCommand::PauseDownload { .. }
            | ShellControlCommand::ResumeDownload { .. }
            | ShellControlCommand::CancelDownload { .. }
            | ShellControlCommand::RetryDownload { .. }
            | ShellControlCommand::ClearDownloads
            | ShellControlCommand::OpenDownloadFolder { .. }
            | ShellControlCommand::DeleteCrashReport { .. }
            | ShellControlCommand::ClearCrashReports
            | ShellControlCommand::ApplyUpdateOnRestart
            | ShellControlCommand::SetDevToolsOpen { .. }
            | ShellControlCommand::AgentControl { .. }
            | ShellControlCommand::SettingsUpdate { .. }
            | ShellControlCommand::SyncConfigure { .. }
            | ShellControlCommand::SyncTrigger
            | ShellControlCommand::ExtensionSetEnabled { .. }
            | ShellControlCommand::SetZoom { .. }
            | ShellControlCommand::ToggleSplitPane { .. }
    )
}

/// Resolve the default URL for startup or `CreateTab { url: None }` from persisted settings.
///
/// Opens [`WELCOME_URL`] only while `settings.onboarding_completed` is `false`; once onboarding
/// is completed, opens `settings.home_url` when set to a non-empty non-welcome URL, or
/// [`HOME_URL`] (`"browsr://home"`).
pub(crate) fn resolve_default_tab_url(settings: &BrowserSettings) -> String {
    if !settings.onboarding_completed {
        return WELCOME_URL.to_owned();
    }
    let home = settings.home_url.trim();
    if !home.is_empty() && home != WELCOME_URL {
        home.to_owned()
    } else {
        HOME_URL.to_owned()
    }
}

/// Minimum allowed per-tab zoom in milli-scale units (`25%`).
pub(crate) const MIN_TAB_ZOOM_MILLI: u32 = 250;
/// Default per-tab zoom in milli-scale units (`100%`).
pub(crate) const DEFAULT_TAB_ZOOM_MILLI: u32 = 1000;
/// Maximum allowed per-tab zoom in milli-scale units (`500%`).
pub(crate) const MAX_TAB_ZOOM_MILLI: u32 = 5000;
/// Maximum absolute zoom delta per `SetZoom` control request.
pub(crate) const MAX_ZOOM_DELTA_MILLI: i32 = 4000;

/// Desktop-only setting mutation applied to authoritative [`BrowserSettings`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum DesktopSettingMutation {
    /// Set `BrowserSettings::theme` (including [`ThemePreference::System`]).
    Theme(ThemePreference),
    /// Set `BrowserSettings::search_engine`.
    SearchEngine(SearchEngine),
    /// Set `BrowserSettings::layout`.
    Layout(LayoutPreference),
    /// Set `BrowserSettings::accent_rgb`.
    AccentRgb([u8; 3]),
    /// Set `BrowserSettings::content_blocking.shield_mode`.
    ShieldMode(ShieldMode),
    /// Enable or disable a built-in [`FilterListKind`].
    FilterList {
        /// Target built-in filter list.
        kind: FilterListKind,
        /// Whether the list should be enabled.
        enabled: bool,
    },
    /// Set `BrowserSettings::autoplay_policy`.
    AutoplayPolicy(AutoplayPolicy),
    /// Set `BrowserSettings::crash_report_endpoint`.
    CrashReportEndpoint(Option<String>),
}

/// Normalized setting update parsed from `ShellControlCommand::SettingsUpdate`.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum NormalizedSetting {
    /// Setting handled by `BrowserCommandService::set_setting` and mirrored to `BrowserSettings`.
    HostCommand {
        /// Canonical host setting key.
        key: &'static str,
        /// Validated JSON value for `BrowserCommandService::set_setting`.
        value: Value,
    },
    /// Setting owned directly by authoritative desktop [`BrowserSettings`].
    Desktop(DesktopSettingMutation),
}

/// Authoritative per-session desktop host state for settings, zoom, and split panes.
#[derive(Debug, Clone, Default)]
pub(crate) struct DesktopControlState {
    /// Authoritative [`BrowserSettings`] synchronized with the host and persisted to disk.
    pub(crate) settings: BrowserSettings,
    /// Optional directory where `settings.json` is atomically persisted.
    pub(crate) settings_dir: Option<PathBuf>,
    /// Authoritative per-tab zoom level in milli-scale units (`250..=5000`).
    pub(crate) tab_zoom_milli: BTreeMap<u64, u32>,
    /// Browser window IDs with split-pane mode currently enabled.
    pub(crate) split_pane_windows: BTreeSet<u64>,
}

impl DesktopControlState {
    /// Initialize from the host's live [`BrowserServerState`] and optional profile directory.
    pub(crate) fn from_host_state<A: EngineAdapter + 'static>(
        state: &BrowserServerState<A>,
        profile_dir: Option<&Path>,
    ) -> Self {
        let settings_dir = profile_dir.map(resolve_settings_dir);
        let mut settings = settings_dir
            .as_deref()
            .and_then(|dir| axp_browser_proto::load_settings(dir).ok())
            .unwrap_or_default();
        if let Ok(snap) = state.commands().get_settings() {
            merge_host_settings(&mut settings, &snap.settings);
        }
        Self {
            settings,
            settings_dir,
            tab_zoom_milli: BTreeMap::new(),
            split_pane_windows: BTreeSet::new(),
        }
    }

    /// Apply a signed milli-scale zoom delta to `tab_id` and return the clamped zoom.
    pub(crate) fn apply_zoom(&mut self, tab_id: u64, delta_milli: i32) -> Result<u32, String> {
        if tab_id == 0 {
            return Err("SetZoom requires non-zero tab_id".to_owned());
        }
        if delta_milli == 0 || delta_milli.abs() > MAX_ZOOM_DELTA_MILLI {
            return Err(format!(
                "SetZoom delta_milli {delta_milli} out of bounds (1..={MAX_ZOOM_DELTA_MILLI})"
            ));
        }
        let current = self
            .tab_zoom_milli
            .get(&tab_id)
            .copied()
            .unwrap_or(DEFAULT_TAB_ZOOM_MILLI);
        let next = current
            .saturating_add_signed(delta_milli)
            .clamp(MIN_TAB_ZOOM_MILLI, MAX_TAB_ZOOM_MILLI);
        self.tab_zoom_milli.insert(tab_id, next);
        Ok(next)
    }

    /// Toggle split-pane mode for `window_id` and return the new enabled state.
    pub(crate) fn toggle_split_pane(&mut self, window_id: u64) -> Result<bool, String> {
        if window_id == 0 {
            return Err("ToggleSplitPane requires non-zero window_id".to_owned());
        }
        let enabled = if self.split_pane_windows.contains(&window_id) {
            self.split_pane_windows.remove(&window_id);
            false
        } else {
            self.split_pane_windows.insert(window_id);
            true
        };
        Ok(enabled)
    }

    /// Apply a [`DesktopSettingMutation`] to [`Self::settings`] and persist if configured.
    pub(crate) fn apply_desktop_mutation(&mut self, mutation: &DesktopSettingMutation) {
        match mutation {
            DesktopSettingMutation::Theme(theme) => self.settings.theme = *theme,
            DesktopSettingMutation::SearchEngine(engine) => self.settings.search_engine = *engine,
            DesktopSettingMutation::Layout(layout) => self.settings.layout = *layout,
            DesktopSettingMutation::AccentRgb(rgb) => self.settings.accent_rgb = *rgb,
            DesktopSettingMutation::ShieldMode(mode) => {
                self.settings.content_blocking.shield_mode = *mode;
            }
            DesktopSettingMutation::FilterList { kind, enabled } => {
                let lists = &mut self.settings.content_blocking.enabled_lists;
                if *enabled {
                    if !lists.contains(kind) {
                        lists.push(*kind);
                    }
                } else {
                    lists.retain(|entry| entry != kind);
                }
            }
            DesktopSettingMutation::AutoplayPolicy(policy) => {
                self.settings.autoplay_policy = *policy;
            }
            DesktopSettingMutation::CrashReportEndpoint(endpoint) => {
                self.settings.crash_report_endpoint = endpoint.clone();
            }
        }
        self.persist_settings();
    }

    /// Mirror a host-accepted setting key/value into [`Self::settings`] and persist if configured.
    pub(crate) fn sync_host_setting(&mut self, key: &str, value: &Value) {
        match key {
            "theme_dark" => {
                if let Some(dark) = value.as_bool() {
                    self.settings.theme = if dark {
                        ThemePreference::Dark
                    } else {
                        ThemePreference::Light
                    };
                }
            }
            "default_zoom" => {
                if let Some(zoom) = value.as_u64().and_then(|v| u16::try_from(v).ok()) {
                    self.settings.default_zoom_percent = zoom;
                }
            }
            "search_suggestions" => {
                if let Some(v) = value.as_bool() {
                    self.settings.search_suggestions = v;
                }
            }
            "show_home_button" => {
                if let Some(v) = value.as_bool() {
                    self.settings.show_home_button = v;
                }
            }
            "check_for_updates" => {
                if let Some(v) = value.as_bool() {
                    self.settings.check_for_updates = v;
                }
            }
            "ask_download_location" => {
                if let Some(v) = value.as_bool() {
                    self.settings.ask_download_location = v;
                }
            }
            "onboarding_completed" => {
                if let Some(v) = value.as_bool() {
                    self.settings.onboarding_completed = v;
                }
            }
            "max_concurrent_downloads" => {
                if let Some(v) = value.as_u64().and_then(|n| u8::try_from(n).ok()) {
                    self.settings.max_concurrent_downloads = v;
                }
            }
            "home_url" => {
                if let Some(v) = value.as_str() {
                    self.settings.home_url = v.to_owned();
                }
            }
            "download_dir" => {
                self.settings.download_dir = value.as_str().map(ToOwned::to_owned);
            }
            _ => {}
        }
        self.persist_settings();
    }

    /// Build a bounded `state://browser/settings` snapshot JSON payload.
    pub(crate) fn settings_snapshot_json<A: EngineAdapter + 'static>(
        &self,
        state: &BrowserServerState<A>,
    ) -> String {
        let (javascript_enabled, do_not_track) = state
            .commands()
            .get_settings()
            .map_or((true, false), |s| (s.javascript_enabled, s.do_not_track));
        let payload = json!({
            "settings": self.settings,
            "theme_dark": self.settings.theme == ThemePreference::Dark,
            "javascript_enabled": javascript_enabled,
            "do_not_track": do_not_track,
        });
        serde_json::to_string(&payload).unwrap_or_else(|_| "{}".to_owned())
    }

    /// Build a bounded `state://browser/ui` snapshot JSON payload for zoom and split-pane state.
    pub(crate) fn ui_snapshot_json(&self, tab_id: Option<u64>, window_id: Option<u64>) -> String {
        let zoom_milli = tab_id.map(|id| {
            self.tab_zoom_milli
                .get(&id)
                .copied()
                .unwrap_or(DEFAULT_TAB_ZOOM_MILLI)
        });
        let split_pane_enabled = window_id.map(|id| self.split_pane_windows.contains(&id));
        let payload = json!({
            "tab_id": tab_id,
            "zoom_milli": zoom_milli,
            "window_id": window_id,
            "split_pane_enabled": split_pane_enabled,
            "tab_zoom_milli": self.tab_zoom_milli,
            "split_pane_windows": self.split_pane_windows,
        });
        serde_json::to_string(&payload).unwrap_or_else(|_| "{}".to_owned())
    }

    fn persist_settings(&self) {
        if let Some(ref dir) = self.settings_dir
            && let Err(err) = axp_browser_proto::save_settings(dir, &self.settings)
        {
            eprintln!("axp-browser desktop: persist settings failed: {err}");
        }
    }
}

fn resolve_settings_dir(profile_dir: &Path) -> PathBuf {
    let is_profile_subdir = profile_dir
        .parent()
        .and_then(Path::file_name)
        .and_then(|n| n.to_str())
        == Some("profiles");
    if is_profile_subdir && let Some(root) = profile_dir.parent().and_then(Path::parent) {
        return root.to_path_buf();
    }
    profile_dir.to_path_buf()
}

fn merge_host_settings(dst: &mut BrowserSettings, host: &BrowserSettings) {
    dst.default_zoom_percent = host.default_zoom_percent;
    dst.search_suggestions = host.search_suggestions;
    dst.show_home_button = host.show_home_button;
    dst.check_for_updates = host.check_for_updates;
    dst.ask_download_location = host.ask_download_location;
    dst.onboarding_completed |= host.onboarding_completed;
    dst.max_concurrent_downloads = host.max_concurrent_downloads;
    let host_home = host.home_url.trim();
    if !host_home.is_empty() && host_home != WELCOME_URL {
        dst.home_url = host.home_url.clone();
    }
    if host.download_dir.is_some() {
        dst.download_dir = host.download_dir.clone();
    }
}

/// Parse and validate any [`BrowserSettings`] key/value pair sent by `browsr://settings`.
pub(crate) fn normalize_setting_for_host(
    key: &str,
    value: &str,
) -> Result<NormalizedSetting, String> {
    if let Some(list_name) = key.strip_prefix("filter_list.") {
        let kind = parse_filter_list_kind(list_name)?;
        let enabled = parse_bool_value(key, value)?;
        return Ok(NormalizedSetting::Desktop(
            DesktopSettingMutation::FilterList { kind, enabled },
        ));
    }
    match key {
        "theme" => parse_theme_setting(value),
        "theme_dark" => host_bool("theme_dark", value),
        "default_zoom_percent" | "default_zoom" => {
            let zoom: u64 = value
                .parse()
                .map_err(|err| format!("invalid zoom value `{value}`: {err}"))?;
            Ok(NormalizedSetting::HostCommand {
                key: "default_zoom",
                value: Value::from(zoom),
            })
        }
        "search_engine" => Ok(NormalizedSetting::Desktop(
            DesktopSettingMutation::SearchEngine(parse_search_engine(value)?),
        )),
        "layout" => Ok(NormalizedSetting::Desktop(DesktopSettingMutation::Layout(
            parse_layout_preference(value)?,
        ))),
        "accent_rgb" => Ok(NormalizedSetting::Desktop(
            DesktopSettingMutation::AccentRgb(parse_accent_rgb(value)?),
        )),
        "shield_mode" => Ok(NormalizedSetting::Desktop(
            DesktopSettingMutation::ShieldMode(parse_shield_mode(value)?),
        )),
        "autoplay_policy" => Ok(NormalizedSetting::Desktop(
            DesktopSettingMutation::AutoplayPolicy(parse_autoplay_policy(value)?),
        )),
        "crash_report_endpoint" => {
            let trimmed = value.trim();
            let opt = (!trimmed.is_empty()).then(|| trimmed.to_owned());
            Ok(NormalizedSetting::Desktop(
                DesktopSettingMutation::CrashReportEndpoint(opt),
            ))
        }
        "search_suggestions" => host_bool("search_suggestions", value),
        "show_home_button" => host_bool("show_home_button", value),
        "check_for_updates" => host_bool("check_for_updates", value),
        "ask_download_location" => host_bool("ask_download_location", value),
        "javascript_enabled" => host_bool("javascript_enabled", value),
        "do_not_track" => host_bool("do_not_track", value),
        "onboarding_completed" => host_bool("onboarding_completed", value),
        "max_concurrent_downloads" => {
            let max: u64 = value
                .parse()
                .map_err(|err| format!("invalid max_concurrent_downloads `{value}`: {err}"))?;
            Ok(NormalizedSetting::HostCommand {
                key: "max_concurrent_downloads",
                value: Value::from(max),
            })
        }
        "home_url" => Ok(NormalizedSetting::HostCommand {
            key: "home_url",
            value: Value::String(value.to_owned()),
        }),
        "download_dir" => {
            let v = if value.is_empty() {
                Value::Null
            } else {
                Value::String(value.to_owned())
            };
            Ok(NormalizedSetting::HostCommand {
                key: "download_dir",
                value: v,
            })
        }
        _ => Err(format!("unsupported setting key `{key}`")),
    }
}

fn parse_bool_value(key: &str, value: &str) -> Result<bool, String> {
    value
        .trim()
        .parse::<bool>()
        .map_err(|err| format!("invalid boolean value `{value}` for `{key}`: {err}"))
}

fn host_bool(key: &'static str, value: &str) -> Result<NormalizedSetting, String> {
    Ok(NormalizedSetting::HostCommand {
        key,
        value: Value::Bool(parse_bool_value(key, value)?),
    })
}

fn parse_theme_setting(value: &str) -> Result<NormalizedSetting, String> {
    match value.trim().to_ascii_lowercase().as_str() {
        "dark" | "true" => Ok(NormalizedSetting::HostCommand {
            key: "theme_dark",
            value: Value::Bool(true),
        }),
        "light" | "false" => Ok(NormalizedSetting::HostCommand {
            key: "theme_dark",
            value: Value::Bool(false),
        }),
        "system" => Ok(NormalizedSetting::Desktop(DesktopSettingMutation::Theme(
            ThemePreference::System,
        ))),
        _ => Err(format!("unsupported theme value `{value}`")),
    }
}

fn parse_search_engine(value: &str) -> Result<SearchEngine, String> {
    match value.trim().to_ascii_lowercase().as_str() {
        "none" => Ok(SearchEngine::None),
        "duckduckgo" => Ok(SearchEngine::DuckDuckGo),
        "kagi" => Ok(SearchEngine::Kagi),
        "brave" => Ok(SearchEngine::Brave),
        "startpage" => Ok(SearchEngine::Startpage),
        "qwant" => Ok(SearchEngine::Qwant),
        "google" => Ok(SearchEngine::Google),
        "bing" => Ok(SearchEngine::Bing),
        "ecosia" => Ok(SearchEngine::Ecosia),
        _ => Err(format!("unsupported search_engine value `{value}`")),
    }
}

fn parse_layout_preference(value: &str) -> Result<LayoutPreference, String> {
    match value.trim().to_ascii_lowercase().as_str() {
        "tabsontop" | "tabs_on_top" => Ok(LayoutPreference::TabsOnTop),
        "tabsonside" | "tabs_on_side" => Ok(LayoutPreference::TabsOnSide),
        "unifiedsidebar" | "unified_sidebar" => Ok(LayoutPreference::UnifiedSidebar),
        _ => Err(format!("unsupported layout value `{value}`")),
    }
}

fn parse_accent_rgb(value: &str) -> Result<[u8; 3], String> {
    let trimmed = value.trim();
    let hex = trimmed.strip_prefix('#').unwrap_or(trimmed);
    if hex.len() == 6 && hex.is_ascii() {
        let r = u8::from_str_radix(&hex[0..2], 16)
            .map_err(|err| format!("invalid accent_rgb `{value}`: {err}"))?;
        let g = u8::from_str_radix(&hex[2..4], 16)
            .map_err(|err| format!("invalid accent_rgb `{value}`: {err}"))?;
        let b = u8::from_str_radix(&hex[4..6], 16)
            .map_err(|err| format!("invalid accent_rgb `{value}`: {err}"))?;
        return Ok([r, g, b]);
    }
    let parts: Vec<&str> = trimmed.split(',').map(str::trim).collect();
    if parts.len() == 3 {
        let r = parts[0]
            .parse::<u8>()
            .map_err(|err| format!("invalid accent_rgb `{value}`: {err}"))?;
        let g = parts[1]
            .parse::<u8>()
            .map_err(|err| format!("invalid accent_rgb `{value}`: {err}"))?;
        let b = parts[2]
            .parse::<u8>()
            .map_err(|err| format!("invalid accent_rgb `{value}`: {err}"))?;
        return Ok([r, g, b]);
    }
    Err(format!("invalid accent_rgb `{value}`"))
}

fn parse_shield_mode(value: &str) -> Result<ShieldMode, String> {
    match value.trim().to_ascii_lowercase().as_str() {
        "standard" => Ok(ShieldMode::Standard),
        "strict" => Ok(ShieldMode::Strict),
        "off" => Ok(ShieldMode::Off),
        _ => Err(format!("unsupported shield_mode value `{value}`")),
    }
}

fn parse_filter_list_kind(value: &str) -> Result<FilterListKind, String> {
    match value.trim().to_ascii_lowercase().as_str() {
        "easylist" | "easy_list" => Ok(FilterListKind::EasyList),
        "easyprivacy" | "easy_privacy" => Ok(FilterListKind::EasyPrivacy),
        "easylistcookie" | "easy_list_cookie" => Ok(FilterListKind::EasyListCookie),
        "fanboyannoyance" | "fanboy_annoyance" => Ok(FilterListKind::FanboyAnnoyance),
        _ => Err(format!("unsupported filter list `{value}`")),
    }
}

fn parse_autoplay_policy(value: &str) -> Result<AutoplayPolicy, String> {
    match value.trim().to_ascii_lowercase().as_str() {
        "blockaudible" | "block_audible" => Ok(AutoplayPolicy::BlockAudible),
        "blockall" | "block_all" => Ok(AutoplayPolicy::BlockAll),
        "allowall" | "allow_all" => Ok(AutoplayPolicy::AllowAll),
        _ => Err(format!("unsupported autoplay_policy value `{value}`")),
    }
}
