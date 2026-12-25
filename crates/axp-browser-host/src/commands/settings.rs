//! Authoritative browser settings commands (`get_settings`, `set_setting`, `reset_settings`).

use axp_browser_proto::{BrowserSettings, ThemePreference};
use axp_browser_store::StoredSetting;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::adapter::EngineAdapter;
use crate::commands::envelope::{ActorContext, BrowserCommandService, ExecOptions};
use crate::commands::idempotency::CommandIdempotencyStore;
use crate::error::HostError;
use crate::server::state_provider::{SETTINGS_URI, UI_URI};

const KEY_JAVASCRIPT_ENABLED: &str = "javascript_enabled";
const KEY_DO_NOT_TRACK: &str = "do_not_track";

/// Snapshot of live [`BrowserSettings`] plus host-level boolean extensions.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SettingsSnapshot {
    /// Core browser settings schema.
    pub settings: BrowserSettings,
    /// Resolved dark-theme flag synced to `HostUiState`.
    pub theme_dark: bool,
    /// Whether JavaScript execution is enabled globally.
    pub javascript_enabled: bool,
    /// Whether the Do-Not-Track preference is enabled.
    pub do_not_track: bool,
    /// Authoritative host state revision.
    pub revision: u64,
}

/// Authoritative outcome returned by [`BrowserCommandService::set_setting`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SettingUpdateResult {
    /// Updated setting key.
    pub key: String,
    /// Validated value applied for `key`.
    pub value: Value,
    /// Authoritative host state revision after the update (or current on `dry_run`).
    pub revision: u64,
    /// Whether this result is a non-mutating `dry_run` preview.
    pub dry_run: bool,
}

fn require_bool(key: &str, value: &Value) -> Result<bool, HostError> {
    value
        .as_bool()
        .ok_or_else(|| HostError::InvalidParams(format!("setting `{key}` expects a boolean value")))
}

fn require_u64_range(key: &str, value: &Value, min: u64, max: u64) -> Result<u64, HostError> {
    let raw = value
        .as_u64()
        .ok_or_else(|| HostError::InvalidParams(format!("setting `{key}` expects an integer")))?;
    if raw < min || raw > max {
        return Err(HostError::InvalidParams(format!(
            "setting `{key}` value {raw} out of range {min}..={max}"
        )));
    }
    Ok(raw)
}

fn validate_home_url(value: &Value) -> Result<String, HostError> {
    let raw = value
        .as_str()
        .ok_or_else(|| HostError::InvalidParams("setting `home_url` expects a string".to_owned()))?
        .trim();
    if raw.is_empty() {
        return Err(HostError::InvalidParams(
            "setting `home_url` cannot be empty".to_owned(),
        ));
    }
    let parsed = url::Url::parse(raw)
        .map_err(|err| HostError::InvalidParams(format!("invalid `home_url` `{raw}`: {err}")))?;
    if !matches!(parsed.scheme(), "http" | "https" | "about" | "browsr") {
        return Err(HostError::InvalidParams(format!(
            "unsupported `home_url` scheme `{}`",
            parsed.scheme()
        )));
    }
    Ok(raw.to_owned())
}

fn setting_category(key: &str) -> &'static str {
    match key {
        "theme_dark" | "default_zoom" | "show_home_button" | "home_url" => "appearance",
        "search_suggestions" => "search",
        "javascript_enabled" | "do_not_track" | "check_for_updates" => "privacy",
        "download_dir" | "ask_download_location" | "max_concurrent_downloads" => "downloads",
        _ => "general",
    }
}

fn read_bool_extension(store: &axp_browser_store::BrowserStore, key: &str, default: bool) -> bool {
    store
        .get_setting(key)
        .ok()
        .flatten()
        .and_then(|s| s.value.as_bool())
        .unwrap_or(default)
}

fn apply_validated_setting(
    settings: &mut BrowserSettings,
    key: &str,
    value: &Value,
) -> Result<(Option<bool>, Option<String>), HostError> {
    let mut theme_dark_update = None;
    let mut home_url_update = None;
    match key {
        "theme_dark" => {
            let dark = require_bool(key, value)?;
            settings.theme = if dark {
                ThemePreference::Dark
            } else {
                ThemePreference::Light
            };
            theme_dark_update = Some(dark);
        }
        "home_url" => {
            let home_url = validate_home_url(value)?;
            settings.home_url = home_url.clone();
            home_url_update = Some(home_url);
        }
        "default_zoom" => {
            let zoom = require_u64_range(key, value, 80, 150)?;
            settings.default_zoom_percent = u16::try_from(zoom)
                .map_err(|_| HostError::InvalidParams("`default_zoom` overflow".to_owned()))?;
        }
        KEY_JAVASCRIPT_ENABLED | KEY_DO_NOT_TRACK => {
            let _ = require_bool(key, value)?;
        }
        "search_suggestions" => settings.search_suggestions = require_bool(key, value)?,
        "show_home_button" => settings.show_home_button = require_bool(key, value)?,
        "check_for_updates" => settings.check_for_updates = require_bool(key, value)?,
        "ask_download_location" => settings.ask_download_location = require_bool(key, value)?,
        "onboarding_completed" => settings.onboarding_completed = require_bool(key, value)?,
        "max_concurrent_downloads" => {
            let max = require_u64_range(key, value, 1, 8)?;
            settings.max_concurrent_downloads = u8::try_from(max).map_err(|_| {
                HostError::InvalidParams("`max_concurrent_downloads` overflow".to_owned())
            })?;
        }
        "download_dir" => {
            if value.is_null() {
                settings.download_dir = None;
            } else if let Some(path) = value.as_str() {
                settings.download_dir = Some(path.to_owned());
            } else {
                return Err(HostError::InvalidParams(
                    "setting `download_dir` expects a string or null".to_owned(),
                ));
            }
        }
        _ => {
            return Err(HostError::InvalidParams(format!(
                "unknown setting key `{key}`"
            )));
        }
    }
    Ok((theme_dark_update, home_url_update))
}

impl<'a, A: EngineAdapter + 'static> BrowserCommandService<'a, A> {
    /// Return the current validated browser settings snapshot.
    pub fn get_settings(&self) -> Result<SettingsSnapshot, HostError> {
        let settings = self
            .state
            .settings_mutex()
            .lock()
            .map_err(|_| HostError::Server("settings mutex poisoned".to_owned()))?
            .clone();
        let store = self.state.persistent_store().store();
        let javascript_enabled = read_bool_extension(store, KEY_JAVASCRIPT_ENABLED, true);
        let do_not_track = read_bool_extension(store, KEY_DO_NOT_TRACK, false);
        Ok(SettingsSnapshot {
            theme_dark: settings.theme == ThemePreference::Dark,
            settings,
            javascript_enabled,
            do_not_track,
            revision: self.state.uri_revision(SETTINGS_URI),
        })
    }

    /// Validate, apply live, and persist a single browser setting key.
    pub fn set_setting(
        &self,
        _actor: &ActorContext,
        key: &str,
        value: Value,
        opts: &ExecOptions,
    ) -> Result<SettingUpdateResult, HostError> {
        let mut live = self
            .state
            .settings_mutex()
            .lock()
            .map_err(|_| HostError::Server("settings mutex poisoned".to_owned()))?;
        self.check_expected_uri_revision(SETTINGS_URI, opts)?;
        let digest = CommandIdempotencyStore::canonical_request_digest(
            "settings.set",
            &json!({ "key": key, "value": value }),
        );
        if let Some(replayed) = self.lookup_idempotency::<SettingUpdateResult>(opts, &digest)? {
            return Ok(replayed);
        }
        // Validate against a clone before mutating live state.
        let mut preview = live.clone();
        let (theme_dark_update, home_url_update) =
            apply_validated_setting(&mut preview, key, &value)?;
        if opts.dry_run {
            return Ok(SettingUpdateResult {
                key: key.to_owned(),
                value,
                revision: self.state.uri_revision(SETTINGS_URI),
                dry_run: true,
            });
        }
        let store = self.state.persistent_store().store();
        let changed = match key {
            KEY_JAVASCRIPT_ENABLED => {
                read_bool_extension(store, KEY_JAVASCRIPT_ENABLED, true)
                    != require_bool(key, &value)?
            }
            KEY_DO_NOT_TRACK => {
                read_bool_extension(store, KEY_DO_NOT_TRACK, false) != require_bool(key, &value)?
            }
            _ => preview != *live,
        };
        if !changed {
            let revision = self.state.uri_revision(SETTINGS_URI);
            drop(live);
            let result = SettingUpdateResult {
                key: key.to_owned(),
                value,
                revision,
                dry_run: false,
            };
            self.record_idempotency(opts, digest, &result)?;
            return Ok(result);
        }
        let stored = StoredSetting {
            key: key.to_owned(),
            value: value.clone(),
            category: setting_category(key).to_owned(),
            updated_at_millis: self.state.persistent_store().now_millis(),
        };
        self.state
            .persistent_store()
            .store()
            .set_setting(&stored)
            .map_err(|err| HostError::Storage(err.to_string()))?;
        *live = preview;
        let revision = self.state.next_rev();
        self.state.persistent_store().bump_revision();
        self.state.notify_state_changed(SETTINGS_URI, revision);
        drop(live);
        if theme_dark_update.is_some() || home_url_update.is_some() {
            self.state.with_ui_state(|ui| {
                if let Some(dark) = theme_dark_update {
                    ui.set_theme_dark(dark);
                }
                if let Some(home_url) = home_url_update {
                    ui.set_home_url(home_url);
                }
            })?;
        }
        self.state.notify_state_changed(UI_URI, revision);
        let result = SettingUpdateResult {
            key: key.to_owned(),
            value,
            revision,
            dry_run: false,
        };
        self.record_idempotency(opts, digest, &result)?;
        Ok(result)
    }

    /// Reset all browser settings to their defaults, clearing persisted overrides.
    pub fn reset_settings(
        &self,
        _actor: &ActorContext,
        opts: &ExecOptions,
    ) -> Result<SettingsSnapshot, HostError> {
        let mut live = self
            .state
            .settings_mutex()
            .lock()
            .map_err(|_| HostError::Server("settings mutex poisoned".to_owned()))?;
        self.check_expected_uri_revision(SETTINGS_URI, opts)?;
        let digest =
            CommandIdempotencyStore::canonical_request_digest("settings.reset", &json!({}));
        if let Some(replayed) = self.lookup_idempotency::<SettingsSnapshot>(opts, &digest)? {
            return Ok(replayed);
        }
        let defaults = BrowserSettings::default();
        let default_dark = defaults.theme == ThemePreference::Dark;
        if opts.dry_run {
            return Ok(SettingsSnapshot {
                theme_dark: default_dark,
                settings: defaults,
                javascript_enabled: true,
                do_not_track: false,
                revision: self.state.uri_revision(SETTINGS_URI),
            });
        }
        let store = self.state.persistent_store().store();
        let prev_js = read_bool_extension(store, KEY_JAVASCRIPT_ENABLED, true);
        let prev_dnt = read_bool_extension(store, KEY_DO_NOT_TRACK, false);
        if *live == defaults && prev_js && !prev_dnt {
            let revision = self.state.uri_revision(SETTINGS_URI);
            drop(live);
            let snapshot = SettingsSnapshot {
                theme_dark: default_dark,
                settings: defaults,
                javascript_enabled: true,
                do_not_track: false,
                revision,
            };
            self.record_idempotency(opts, digest, &snapshot)?;
            return Ok(snapshot);
        }
        store
            .reset_settings()
            .map_err(|err| HostError::Storage(err.to_string()))?;
        *live = defaults.clone();
        let revision = self.state.next_rev();
        self.state.persistent_store().bump_revision();
        self.state.notify_state_changed(SETTINGS_URI, revision);
        drop(live);
        let default_home = defaults.home_url.clone();
        self.state.with_ui_state(|ui| {
            ui.set_theme_dark(default_dark);
            ui.set_home_url(default_home);
        })?;
        self.state.notify_state_changed(UI_URI, revision);
        let snapshot = SettingsSnapshot {
            theme_dark: default_dark,
            settings: defaults,
            javascript_enabled: true,
            do_not_track: false,
            revision,
        };
        self.record_idempotency(opts, digest, &snapshot)?;
        Ok(snapshot)
    }
}
