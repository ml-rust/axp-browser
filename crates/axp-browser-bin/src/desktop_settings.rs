//! Authoritative desktop settings normalization, per-tab zoom, and split-pane state.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use axp_browser_host::{ActorContext, BrowserServerState, EngineAdapter, ExecOptions};
use axp_browser_proto::{
    AutoplayPolicy, BrowserSettings, FilterListKind, LastTabCloseBehavior, LayoutPreference,
    SearchEngine, ShellControlCommand, ShieldMode, ThemePreference, WELCOME_URL,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

const EXTRA_SETTINGS_FILE_NAME: &str = "desktop_settings.json";

/// Default home page URL opened once onboarding has been completed.
pub(crate) const HOME_URL: &str = "browsr://home";

/// Return `true` if `command` is whitelisted for the privileged desktop shell control channel.
pub(crate) fn is_allowed_desktop_control_command(command: &ShellControlCommand) -> bool {
    use ShellControlCommand as C;
    matches!(
        command,
        C::OpenExternalUrl { .. }
            | C::TakeOver { .. }
            | C::ResumeAgent { .. }
            | C::SwitchWorkspace { .. }
            | C::Navigate { .. }
            | C::Back { .. }
            | C::Forward { .. }
            | C::Reload { .. }
            | C::CreateTab { .. }
            | C::CloseTab { .. }
            | C::ActivateTab { .. }
            | C::ApprovePermission { .. }
            | C::SetSitePermission { .. }
            | C::RevokePermission { .. }
            | C::ClearPermissions
            | C::PauseDownload { .. }
            | C::ResumeDownload { .. }
            | C::CancelDownload { .. }
            | C::RetryDownload { .. }
            | C::ClearDownloads
            | C::OpenDownloadFolder { .. }
            | C::DeleteCrashReport { .. }
            | C::ClearCrashReports
            | C::ApplyUpdateOnRestart
            | C::SetDevToolsOpen { .. }
            | C::AgentControl { .. }
            | C::SettingsUpdate { .. }
            | C::SyncConfigure { .. }
            | C::SyncTrigger
            | C::ExtensionSetEnabled { .. }
            | C::SetZoom { .. }
            | C::ToggleSplitPane { .. }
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

/// Extended desktop-shell settings persisted alongside [`BrowserSettings`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct DesktopExtraSettings {
    pub(crate) bookmarks_bar: bool,
    pub(crate) sidebar_mode: String,
    pub(crate) open_on_startup: String,
    pub(crate) confirm_before_closing: bool,
    pub(crate) toolbar_density: String,
    pub(crate) show_tab_previews: bool,
    pub(crate) restore_pinned_tabs: bool,
}

impl Default for DesktopExtraSettings {
    fn default() -> Self {
        Self {
            bookmarks_bar: false,
            sidebar_mode: "expanded".to_owned(),
            open_on_startup: "new_tab".to_owned(),
            confirm_before_closing: true,
            toolbar_density: "standard".to_owned(),
            show_tab_previews: true,
            restore_pinned_tabs: true,
        }
    }
}

/// Desktop-only setting mutation applied to authoritative desktop settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum DesktopSettingMutation {
    Theme(ThemePreference),
    SearchEngine(SearchEngine),
    Layout(LayoutPreference),
    AccentRgb([u8; 3]),
    ShieldMode(ShieldMode),
    FilterList { kind: FilterListKind, enabled: bool },
    AutoplayPolicy(AutoplayPolicy),
    CrashReportEndpoint(Option<String>),
    LastTabCloseBehavior(LastTabCloseBehavior),
    ExtraBool(&'static str, Option<bool>),
    ExtraStr(&'static str, Option<&'static str>),
}

/// Normalized setting update parsed from `ShellControlCommand::SettingsUpdate`.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum NormalizedSetting {
    HostCommand { key: &'static str, value: Value },
    Desktop(DesktopSettingMutation),
    TabMute(Option<bool>),
    Bookmark { add: bool, value: String },
}

/// Authoritative per-session desktop host state for settings, zoom, and split panes.
#[derive(Debug, Clone, Default)]
pub(crate) struct DesktopControlState {
    pub(crate) settings: BrowserSettings,
    pub(crate) extra: DesktopExtraSettings,
    pub(crate) settings_dir: Option<PathBuf>,
    pub(crate) tab_zoom_milli: BTreeMap<u64, u32>,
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
        let extra = settings_dir
            .as_deref()
            .map(load_extra_settings)
            .unwrap_or_default();
        if let Ok(snap) = state.commands().get_settings() {
            merge_host_settings(&mut settings, &snap.settings);
        }
        Self {
            settings,
            extra,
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
            return Err(format!("SetZoom delta_milli {delta_milli} out of bounds"));
        }
        let next = if delta_milli == DEFAULT_TAB_ZOOM_MILLI as i32 {
            DEFAULT_TAB_ZOOM_MILLI
        } else {
            let cur = self
                .tab_zoom_milli
                .get(&tab_id)
                .copied()
                .unwrap_or(DEFAULT_TAB_ZOOM_MILLI);
            cur.saturating_add_signed(delta_milli)
                .clamp(MIN_TAB_ZOOM_MILLI, MAX_TAB_ZOOM_MILLI)
        };
        self.tab_zoom_milli.insert(tab_id, next);
        Ok(next)
    }

    /// Toggle split-pane mode for `window_id` and return the new enabled state.
    pub(crate) fn toggle_split_pane(&mut self, window_id: u64) -> Result<bool, String> {
        if window_id == 0 {
            return Err("ToggleSplitPane requires non-zero window_id".to_owned());
        }
        Ok(if self.split_pane_windows.remove(&window_id) {
            false
        } else {
            self.split_pane_windows.insert(window_id);
            true
        })
    }

    /// Apply a [`DesktopSettingMutation`] to [`Self::settings`] and persist if configured.
    pub(crate) fn apply_desktop_mutation(&mut self, mutation: &DesktopSettingMutation) {
        use DesktopSettingMutation as M;
        match mutation {
            M::Theme(t) => self.settings.theme = *t,
            M::SearchEngine(e) => self.settings.search_engine = *e,
            M::Layout(l) => self.settings.layout = *l,
            M::AccentRgb(rgb) => self.settings.accent_rgb = *rgb,
            M::ShieldMode(m) => self.settings.content_blocking.shield_mode = *m,
            M::FilterList { kind, enabled } => {
                let lists = &mut self.settings.content_blocking.enabled_lists;
                if *enabled && !lists.contains(kind) {
                    lists.push(*kind);
                } else if !*enabled {
                    lists.retain(|entry| entry != kind);
                }
            }
            M::AutoplayPolicy(p) => self.settings.autoplay_policy = *p,
            M::CrashReportEndpoint(ep) => self.settings.crash_report_endpoint = ep.clone(),
            M::LastTabCloseBehavior(b) => self.settings.last_tab_close_behavior = *b,
            M::ExtraBool(key, val) => {
                let target = match *key {
                    "bookmarks_bar" => &mut self.extra.bookmarks_bar,
                    "confirm_before_closing" => &mut self.extra.confirm_before_closing,
                    "show_tab_previews" => &mut self.extra.show_tab_previews,
                    "restore_pinned_tabs" => &mut self.extra.restore_pinned_tabs,
                    _ => {
                        self.persist_settings();
                        return;
                    }
                };
                *target = val.unwrap_or(!*target);
            }
            M::ExtraStr(key, val) => match *key {
                "sidebar_mode" => {
                    let next = val.unwrap_or_else(|| next_sidebar_mode(&self.extra.sidebar_mode));
                    self.extra.sidebar_mode = next.to_owned();
                }
                "open_on_startup" => {
                    if let Some(v) = val {
                        self.extra.open_on_startup = (*v).to_owned();
                    }
                }
                "toolbar_density" => {
                    if let Some(v) = val {
                        self.extra.toolbar_density = (*v).to_owned();
                    }
                }
                _ => {}
            },
        }
        self.persist_settings();
    }

    /// Mirror a host-accepted setting key/value into [`Self::settings`] and persist if configured.
    pub(crate) fn sync_host_setting(&mut self, key: &str, value: &Value) {
        if let Some(v) = value.as_bool() {
            match key {
                "theme_dark" => {
                    self.settings.theme = if v {
                        ThemePreference::Dark
                    } else {
                        ThemePreference::Light
                    };
                }
                "search_suggestions" => self.settings.search_suggestions = v,
                "show_home_button" => self.settings.show_home_button = v,
                "check_for_updates" => self.settings.check_for_updates = v,
                "ask_download_location" => self.settings.ask_download_location = v,
                "onboarding_completed" => self.settings.onboarding_completed = v,
                _ => {}
            }
        }
        match key {
            "default_zoom" => {
                if let Some(z) = value.as_u64().and_then(|v| u16::try_from(v).ok()) {
                    self.settings.default_zoom_percent = z;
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
            "download_dir" => self.settings.download_dir = value.as_str().map(ToOwned::to_owned),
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
        let mut settings_obj = serde_json::to_value(&self.settings).unwrap_or_else(|_| json!({}));
        let extra_obj = serde_json::to_value(&self.extra).unwrap_or_else(|_| json!({}));
        let mut payload = json!({
            "settings": {},
            "theme_dark": self.settings.theme == ThemePreference::Dark,
            "javascript_enabled": javascript_enabled,
            "do_not_track": do_not_track,
            "last_tab_close_behavior": self.settings.last_tab_close_behavior,
        });
        if let Some(src) = extra_obj.as_object() {
            for target in [&mut settings_obj, &mut payload] {
                if let Some(dst) = target.as_object_mut() {
                    dst.extend(src.iter().map(|(k, v)| (k.clone(), v.clone())));
                }
            }
        }
        payload["settings"] = settings_obj;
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
        let Some(ref dir) = self.settings_dir else {
            return;
        };
        if let Err(err) = axp_browser_proto::save_settings(dir, &self.settings) {
            eprintln!("axp-browser desktop: persist settings failed: {err}");
        }
        if let Err(err) = save_extra_settings(dir, &self.extra) {
            eprintln!("axp-browser desktop: persist desktop settings failed: {err}");
        }
    }
}

fn resolve_settings_dir(profile_dir: &Path) -> PathBuf {
    let parent = profile_dir.parent();
    if parent.and_then(Path::file_name).and_then(|n| n.to_str()) == Some("profiles")
        && let Some(root) = parent.and_then(Path::parent)
    {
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
    use DesktopSettingMutation as M;
    use NormalizedSetting as N;
    if let Some(name) = key.strip_prefix("filter_list.") {
        let kind = match name.trim().to_ascii_lowercase().as_str() {
            "easylist" | "easy_list" => FilterListKind::EasyList,
            "easyprivacy" | "easy_privacy" => FilterListKind::EasyPrivacy,
            "easylistcookie" | "easy_list_cookie" => FilterListKind::EasyListCookie,
            "fanboyannoyance" | "fanboy_annoyance" => FilterListKind::FanboyAnnoyance,
            _ => return Err(format!("unsupported filter list `{name}`")),
        };
        return Ok(N::Desktop(M::FilterList {
            kind,
            enabled: parse_bool_value(key, value)?,
        }));
    }
    let lower = value.trim().to_ascii_lowercase();
    match key {
        "theme" => match lower.as_str() {
            "dark" | "true" => host_bool("theme_dark", "true"),
            "light" | "false" => host_bool("theme_dark", "false"),
            "system" => Ok(N::Desktop(M::Theme(ThemePreference::System))),
            _ => Err(format!("unsupported theme value `{value}`")),
        },
        "theme_dark" => host_bool("theme_dark", value),
        "search_suggestions" => host_bool("search_suggestions", value),
        "show_home_button" => host_bool("show_home_button", value),
        "check_for_updates" => host_bool("check_for_updates", value),
        "ask_download_location" => host_bool("ask_download_location", value),
        "javascript_enabled" => host_bool("javascript_enabled", value),
        "do_not_track" => host_bool("do_not_track", value),
        "onboarding_completed" => host_bool("onboarding_completed", value),
        "default_zoom_percent" | "default_zoom" => host_u64("default_zoom", value),
        "max_concurrent_downloads" => host_u64("max_concurrent_downloads", value),
        "home_url" => Ok(N::HostCommand {
            key: "home_url",
            value: Value::String(value.to_owned()),
        }),
        "download_dir" => Ok(N::HostCommand {
            key: "download_dir",
            value: if value.is_empty() {
                Value::Null
            } else {
                Value::String(value.to_owned())
            },
        }),
        "search_engine" => Ok(N::Desktop(M::SearchEngine(parse_search_engine(
            &lower, value,
        )?))),
        "layout" => Ok(N::Desktop(M::Layout(match lower.as_str() {
            "tabsontop" | "tabs_on_top" => LayoutPreference::TabsOnTop,
            "tabsonside" | "tabs_on_side" => LayoutPreference::TabsOnSide,
            "unifiedsidebar" | "unified_sidebar" => LayoutPreference::UnifiedSidebar,
            _ => return Err(format!("unsupported layout value `{value}`")),
        }))),
        "accent_rgb" => Ok(N::Desktop(M::AccentRgb(parse_accent_rgb(value)?))),
        "shield_mode" => Ok(N::Desktop(M::ShieldMode(match lower.as_str() {
            "standard" => ShieldMode::Standard,
            "strict" => ShieldMode::Strict,
            "off" => ShieldMode::Off,
            _ => return Err(format!("unsupported shield_mode value `{value}`")),
        }))),
        "autoplay_policy" => Ok(N::Desktop(M::AutoplayPolicy(match lower.as_str() {
            "blockaudible" | "block_audible" => AutoplayPolicy::BlockAudible,
            "blockall" | "block_all" => AutoplayPolicy::BlockAll,
            "allowall" | "allow_all" => AutoplayPolicy::AllowAll,
            _ => return Err(format!("unsupported autoplay_policy value `{value}`")),
        }))),
        "crash_report_endpoint" => {
            let trimmed = value.trim();
            Ok(N::Desktop(M::CrashReportEndpoint(
                (!trimmed.is_empty()).then(|| trimmed.to_owned()),
            )))
        }
        _ => normalize_extra_setting(key, value, &lower),
    }
}

fn normalize_extra_setting(
    key: &str,
    value: &str,
    lower: &str,
) -> Result<NormalizedSetting, String> {
    use DesktopSettingMutation as M;
    use NormalizedSetting as N;
    match key {
        "last_tab_close_behavior" => Ok(N::Desktop(M::LastTabCloseBehavior(match lower {
            "show_home_page" | "showhomepage" | "show home page" => {
                LastTabCloseBehavior::ShowHomePage
            }
            "close_window" | "closewindow" | "close window" => LastTabCloseBehavior::CloseWindow,
            _ => return Err(format!("unsupported last_tab_close_behavior `{value}`")),
        }))),
        "bookmarks_bar" => extra_bool("bookmarks_bar", value),
        "confirm_before_closing" => extra_bool("confirm_before_closing", value),
        "show_tab_previews" => extra_bool("show_tab_previews", value),
        "restore_pinned_tabs" => extra_bool("restore_pinned_tabs", value),
        "sidebar_mode" => Ok(N::Desktop(M::ExtraStr(
            "sidebar_mode",
            match lower {
                "expanded" | "vertical_expanded" | "verticalexpanded" => Some("expanded"),
                "compact" | "vertical_compact" | "verticalcompact" => Some("compact"),
                "collapsed" | "top_tab_strip" | "toptabstrip" => Some("collapsed"),
                "auto_hide" | "autohide" => Some("auto_hide"),
                "toggle" => None,
                _ => return Err(format!("unsupported sidebar_mode value `{value}`")),
            },
        ))),
        "open_on_startup" => Ok(N::Desktop(M::ExtraStr(
            "open_on_startup",
            Some(match lower {
                "new_tab" | "newtab" | "new tab" => "new_tab",
                "continue_session" | "continuesession" | "continue session" => "continue_session",
                "home_page" | "homepage" | "home page" => "home_page",
                _ => return Err(format!("unsupported open_on_startup value `{value}`")),
            }),
        ))),
        "toolbar_density" => Ok(N::Desktop(M::ExtraStr(
            "toolbar_density",
            Some(match lower {
                "standard" => "standard",
                "compact" => "compact",
                "comfortable" => "comfortable",
                _ => return Err(format!("unsupported toolbar_density value `{value}`")),
            }),
        ))),
        "tab.mute" => Ok(N::TabMute(parse_bool_or_toggle(key, value)?)),
        "bookmark.add" | "bookmark.remove" => {
            let trimmed = value.trim();
            if trimmed.is_empty() {
                return Err(format!("{key} requires a non-empty value"));
            }
            Ok(N::Bookmark {
                add: key == "bookmark.add",
                value: trimmed.to_owned(),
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

fn host_u64(key: &'static str, value: &str) -> Result<NormalizedSetting, String> {
    let n: u64 = value
        .parse()
        .map_err(|err| format!("invalid `{key}` value `{value}`: {err}"))?;
    Ok(NormalizedSetting::HostCommand {
        key,
        value: Value::from(n),
    })
}

fn extra_bool(key: &'static str, value: &str) -> Result<NormalizedSetting, String> {
    Ok(NormalizedSetting::Desktop(
        DesktopSettingMutation::ExtraBool(key, parse_bool_or_toggle(key, value)?),
    ))
}

fn parse_search_engine(lower: &str, raw: &str) -> Result<SearchEngine, String> {
    match lower {
        "none" => Ok(SearchEngine::None),
        "duckduckgo" => Ok(SearchEngine::DuckDuckGo),
        "kagi" => Ok(SearchEngine::Kagi),
        "brave" => Ok(SearchEngine::Brave),
        "startpage" => Ok(SearchEngine::Startpage),
        "qwant" => Ok(SearchEngine::Qwant),
        "google" => Ok(SearchEngine::Google),
        "bing" => Ok(SearchEngine::Bing),
        "ecosia" => Ok(SearchEngine::Ecosia),
        _ => Err(format!("unsupported search_engine value `{raw}`")),
    }
}

fn parse_accent_rgb(value: &str) -> Result<[u8; 3], String> {
    let trimmed = value.trim();
    let hex = trimmed.strip_prefix('#').unwrap_or(trimmed);
    let err = || format!("invalid accent_rgb `{value}`");
    if hex.len() == 6 && hex.is_ascii() {
        return Ok([
            u8::from_str_radix(&hex[0..2], 16).map_err(|_| err())?,
            u8::from_str_radix(&hex[2..4], 16).map_err(|_| err())?,
            u8::from_str_radix(&hex[4..6], 16).map_err(|_| err())?,
        ]);
    }
    let p: Vec<&str> = trimmed.split(',').map(str::trim).collect();
    if p.len() == 3 {
        return Ok([
            p[0].parse().map_err(|_| err())?,
            p[1].parse().map_err(|_| err())?,
            p[2].parse().map_err(|_| err())?,
        ]);
    }
    Err(err())
}

fn parse_bool_or_toggle(key: &str, value: &str) -> Result<Option<bool>, String> {
    match value.trim().to_ascii_lowercase().as_str() {
        "true" => Ok(Some(true)),
        "false" => Ok(Some(false)),
        "toggle" => Ok(None),
        _ => Err(format!("invalid boolean/toggle `{value}` for `{key}`")),
    }
}

fn next_sidebar_mode(current: &str) -> &'static str {
    match current {
        "expanded" => "compact",
        "compact" => "auto_hide",
        "auto_hide" => "collapsed",
        _ => "expanded",
    }
}

fn is_symlink_path(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink())
}

fn load_extra_settings(dir: &Path) -> DesktopExtraSettings {
    let path = dir.join(EXTRA_SETTINGS_FILE_NAME);
    if is_symlink_path(dir) || is_symlink_path(&path) {
        return DesktopExtraSettings::default();
    }
    fs::read(&path)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

fn save_extra_settings(dir: &Path, extra: &DesktopExtraSettings) -> Result<(), String> {
    let path = dir.join(EXTRA_SETTINGS_FILE_NAME);
    if is_symlink_path(dir) || is_symlink_path(&path) {
        return Err("refusing to write extra settings through symlink".to_owned());
    }
    fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let bytes = serde_json::to_vec_pretty(extra).map_err(|e| e.to_string())?;
    let tmp = dir.join(format!(".desktop_settings.{}.tmp", std::process::id()));
    fs::write(&tmp, &bytes)
        .and_then(|()| fs::rename(&tmp, &path))
        .map_err(|err| {
            let _ = fs::remove_file(&tmp);
            err.to_string()
        })
}

/// Apply an authoritative `tab.mute` update to the active desktop tab.
pub(crate) async fn apply_tab_mute<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    window_id: u64,
    value: Option<bool>,
) {
    let Some(tab_id) = state.active_tab_id(window_id) else {
        return;
    };
    let next = match value {
        Some(b) => b,
        None => !state.get_tab(tab_id).await.is_ok_and(|t| t.muted),
    };
    let _ = state
        .commands()
        .set_tab_muted(&ActorContext::Human, tab_id, next, &ExecOptions::default())
        .await;
}

/// Apply an authoritative bookmark addition or removal to `BrowserStore`.
pub(crate) fn apply_bookmark_setting<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    add: bool,
    raw: &str,
) {
    let (cmds, opts) = (state.commands(), ExecOptions::default());
    let obj = serde_json::from_str::<Value>(raw).ok();
    let field = |k: &str| {
        obj.as_ref()
            .and_then(|v| v.get(k))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
    };
    if add {
        let url = field("url").unwrap_or(raw);
        let folder = field("folder").or_else(|| field("folder_id"));
        if let Err(err) =
            cmds.add_bookmark(&ActorContext::Human, url, field("title"), folder, &opts)
        {
            eprintln!("axp-browser desktop: add_bookmark({url}) failed: {err}");
        }
        return;
    }
    let key = field("id").or_else(|| field("url")).unwrap_or(raw);
    if cmds
        .remove_bookmark(&ActorContext::Human, key, &opts)
        .is_ok_and(|r| r.removed)
    {
        return;
    }
    if let Ok(list) = cmds.list_bookmarks(None) {
        for bm in list.into_iter().filter(|b| b.url == key) {
            let _ = cmds.remove_bookmark(&ActorContext::Human, &bm.id, &opts);
        }
    }
}

/// Derive a clean human-readable tab title from the renderer `<title>` and committed URL.
pub(crate) fn resolve_tab_title(doc_title: &str, url: &str) -> String {
    let t = doc_title.trim();
    if !t.is_empty() && !t.eq_ignore_ascii_case("about:blank") {
        return t.to_owned();
    }
    let u = url.trim();
    if u.is_empty() || u.eq_ignore_ascii_case("about:blank") {
        return "New Tab".to_owned();
    }
    if let Some(route) = u.strip_prefix("browsr://") {
        let base = route.split(['/', '?', '#']).next().unwrap_or("").trim();
        let mut ch = base.chars();
        return match ch.next() {
            Some(c) if !base.eq_ignore_ascii_case("home") => {
                format!("{}{}", c.to_uppercase(), ch.as_str())
            }
            _ => "New Tab".to_owned(),
        };
    }
    if let Some(rest) = u
        .strip_prefix("https://")
        .or_else(|| u.strip_prefix("http://"))
    {
        let auth = rest.split(['/', '?', '#']).next().unwrap_or("");
        let host = auth.rsplit_once('@').map_or(auth, |(_, h)| h).trim();
        let clean = host
            .strip_prefix("www.")
            .or_else(|| host.strip_prefix("WWW."))
            .unwrap_or(host);
        if !clean.is_empty() {
            return clean.to_owned();
        }
    }
    u.strip_prefix("file://")
        .and_then(|p| p.rsplit('/').find(|s| !s.is_empty()))
        .unwrap_or(u)
        .to_owned()
}

/// Enrich a `state://browser/tabs` JSON snapshot with live titles and `pinned`/`muted` flags.
pub(crate) async fn enrich_tabs_snapshot_json<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    raw_json: &str,
) -> String {
    let Ok(mut root) = serde_json::from_str::<Value>(raw_json) else {
        return raw_json.to_owned();
    };
    let Some(tabs) = root.get_mut("tabs").and_then(Value::as_array_mut) else {
        return raw_json.to_owned();
    };
    for item in tabs.iter_mut() {
        let Some(obj) = item.as_object_mut() else {
            continue;
        };
        let Some(tab_id) = obj.get("tab_id").and_then(Value::as_u64) else {
            continue;
        };
        let url = obj
            .get("url")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let mut title = obj
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        if let Ok(tab) = state.get_tab(tab_id).await {
            if let Ok(snap) = state.adapter().query_devtools(tab.root_frame_id).await
                && !snap.title.trim().is_empty()
            {
                title = snap.title;
            }
            obj.insert("pinned".to_owned(), Value::Bool(tab.pinned));
            obj.insert("muted".to_owned(), Value::Bool(tab.muted));
        }
        obj.insert(
            "title".to_owned(),
            Value::String(resolve_tab_title(&title, &url)),
        );
    }
    serde_json::to_string(&root).unwrap_or_else(|_| raw_json.to_owned())
}
