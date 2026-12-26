//! Host-side window-independent UI state holder backed by `axp-browser-ui`.

use axp_browser_compositor::{CompositorFrameInput, composite_frame};
use axp_browser_present::{
    DamageRect, MAX_ENCODED_CAPTURE_BYTES, SensitiveReason, SensitiveRect, encode_rgba_png,
    mask_rgba_for_agent,
};
use axp_browser_proto::ControlOwner;
use axp_browser_ui::{
    ActorOrigin, CommandDispatcher, CommandOutcome, ControlNode, ControlRegistry, DevToolsTab,
    LayoutInput, ProfileRowInput, TabLayoutItem, UiCommand, UiError, UiSensitiveReason, UiState,
    build_chrome_control_tree, compute_chrome_layout, opaque_control_id,
};
use bytes::Bytes;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::server::tab_snapshot::TabSnapshot;

/// Default headless viewport width in logical pixels.
pub const DEFAULT_UI_WIDTH: u32 = 1280;
/// Default headless viewport height in logical pixels.
pub const DEFAULT_UI_HEIGHT: u32 = 800;

/// Canonical browser menu entry exposed via `browser.ui.menu_list` and `browser.ui.menu_invoke`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MenuEntry {
    /// Stable menu entry identifier (e.g., `"file.new_tab"`).
    pub id: String,
    /// Top-level menu group label (e.g., `"File"`, `"View"`).
    pub menu: String,
    /// User-facing menu item label.
    pub label: String,
    /// Canonical [`UiCommand`] name invoked by this entry.
    pub command: String,
    /// Optional keyboard shortcut string.
    pub shortcut: Option<String>,
    /// Whether this menu item is currently enabled.
    pub enabled: bool,
}

/// Host wrapper around [`UiState`] plus logical viewport dimensions and attachment state.
#[derive(Debug, Clone)]
pub struct HostUiState {
    ui: UiState,
    viewport_width: u32,
    viewport_height: u32,
    attached: bool,
    view_epoch: u64,
    cached_capture: Option<(u64, String, String)>,
}

impl Default for HostUiState {
    fn default() -> Self {
        Self::new(DEFAULT_UI_WIDTH, DEFAULT_UI_HEIGHT)
    }
}

impl HostUiState {
    /// Create a new [`HostUiState`] with the given logical viewport dimensions.
    #[must_use]
    pub fn new(viewport_width: u32, viewport_height: u32) -> Self {
        Self {
            ui: UiState::default(),
            viewport_width,
            viewport_height,
            attached: false,
            view_epoch: 1,
            cached_capture: None,
        }
    }

    /// Update the measured logical viewport dimensions and window attachment flag.
    pub const fn set_measured_viewport(&mut self, width: u32, height: u32, attached: bool) {
        self.viewport_width = width;
        self.viewport_height = height;
        self.attached = attached;
    }

    /// Return `true` when a native viewer surface is currently attached.
    #[must_use]
    pub const fn is_attached(&self) -> bool {
        self.attached
    }

    /// Return the current measured logical viewport `(width, height)`.
    #[must_use]
    pub const fn viewport(&self) -> (u32, u32) {
        (self.viewport_width, self.viewport_height)
    }

    /// Current monotonic UI state revision.
    #[must_use]
    pub const fn revision(&self) -> u64 {
        self.ui.revision
    }

    /// Current monotonic view epoch bound into opaque UI control handles.
    #[must_use]
    pub const fn view_epoch(&self) -> u64 {
        self.view_epoch
    }

    /// Advance and return the view epoch, invalidating previously issued handles.
    pub const fn bump_view_epoch(&mut self) -> u64 {
        self.view_epoch = self.view_epoch.saturating_add(1);
        self.view_epoch
    }

    /// Format a raw control identifier as a view-epoch-bound handle (`v<epoch>:<raw_id>`).
    #[must_use]
    pub fn format_handle(&self, raw_id: &str) -> String {
        format!("v{}:{raw_id}", self.view_epoch)
    }

    /// Resolve a view-epoch-bound control handle (`v<epoch>:<raw_id>`) to its raw control ID.
    ///
    /// Fails closed on any unprefixed, malformed, empty, or stale-epoch handle.
    ///
    /// # Errors
    /// Returns an error string when `handle` lacks a valid `v<epoch>:` prefix or its epoch
    /// does not match [`Self::view_epoch`].
    pub fn resolve_handle<'a>(&self, handle: &'a str) -> Result<&'a str, String> {
        let Some(rest) = handle.strip_prefix('v') else {
            return Err("invalid control_id: missing view epoch prefix".to_owned());
        };
        let Some((epoch_str, raw_id)) = rest.split_once(':') else {
            return Err("invalid control_id: malformed view epoch".to_owned());
        };
        if raw_id.is_empty() {
            return Err("invalid control_id: empty handle identifier".to_owned());
        }
        let epoch = epoch_str
            .parse::<u64>()
            .map_err(|_| "invalid control_id: malformed view epoch".to_owned())?;
        if epoch != self.view_epoch {
            return Err("stale control_id: view epoch changed".to_owned());
        }
        Ok(raw_id)
    }

    /// Composite, mask, PNG-encode, and cache the current chrome frame artifacts.
    ///
    /// Returns `(masked_artifact_id, unmasked_artifact_id)` stored in `artifact_store`.
    pub fn ensure_ui_capture_artifacts(
        &mut self,
        live_tabs: &[TabSnapshot],
        active_tab_id: Option<u64>,
        artifact_store: &axp_core::ArtifactStore,
    ) -> Option<(String, String)> {
        let cache_key = self.ui.revision.rotate_left(21)
            ^ self.view_epoch.rotate_left(7)
            ^ (live_tabs.len() as u64);
        if let Some((key, masked_id, unmasked_id)) = &self.cached_capture
            && *key == cache_key
        {
            return Some((masked_id.clone(), unmasked_id.clone()));
        }

        let input = self.layout_input_with_tabs(live_tabs, active_tab_id);
        let (width, height) = self.viewport();
        let layout = compute_chrome_layout(&input, width, height);
        let controls = build_chrome_control_tree(&layout, &input);

        let mut composited = composite_frame(&CompositorFrameInput {
            width,
            height,
            layout_input: &input,
            web_panes: &[],
            overlays: &[],
            frame_rev: self.ui.revision,
        })
        .ok()?;

        let unmasked_png = encode_rgba_png(
            composited.width,
            composited.height,
            &composited.rgba,
            MAX_ENCODED_CAPTURE_BYTES,
        )
        .ok()?;
        let unmasked_meta = artifact_store
            .put_with_filename(
                "image/png",
                Some(format!(
                    "ui-frame-unmasked-rev{}-ep{}.png",
                    self.ui.revision, self.view_epoch
                )),
                Bytes::from(unmasked_png),
            )
            .ok()?;

        let sensitive_rects = ui_sensitive_rects_to_present(&controls, 1.0);
        mask_rgba_for_agent(
            composited.width,
            composited.height,
            &mut composited.rgba,
            &sensitive_rects,
        )
        .ok()?;

        let masked_png = encode_rgba_png(
            composited.width,
            composited.height,
            &composited.rgba,
            MAX_ENCODED_CAPTURE_BYTES,
        )
        .ok()?;
        let masked_meta = artifact_store
            .put_with_filename(
                "image/png",
                Some(format!(
                    "ui-frame-masked-rev{}-ep{}.png",
                    self.ui.revision, self.view_epoch
                )),
                Bytes::from(masked_png),
            )
            .ok()?;

        self.cached_capture = Some((cache_key, masked_meta.id.clone(), unmasked_meta.id.clone()));
        Some((masked_meta.id, unmasked_meta.id))
    }

    /// Build a [`LayoutInput`] from live [`TabSnapshot`] records and the authoritative active tab.
    #[must_use]
    pub fn layout_input_with_tabs(
        &self,
        live_tabs: &[TabSnapshot],
        active_tab_id: Option<u64>,
    ) -> LayoutInput {
        let tabs: Vec<TabLayoutItem> = live_tabs
            .iter()
            .map(|snap| TabLayoutItem {
                tab_id: snap.tab_id,
                title: strip_url_credentials(&snap.url),
                url: snap.url.clone(),
                active: active_tab_id == Some(snap.tab_id),
                agent_active: snap.control_owner == ControlOwner::Agent,
            })
            .collect();
        let active_url = active_tab_id
            .and_then(|id| live_tabs.iter().find(|s| s.tab_id == id))
            .map(|s| s.url.clone());
        let omnibox_text = if self.ui.omnibox_focused && !self.ui.omnibox_text.is_empty() {
            self.ui.omnibox_text.clone()
        } else {
            active_url.unwrap_or_else(|| self.ui.omnibox_text.clone())
        };
        LayoutInput {
            window_id: 1,
            sidebar_mode: self.ui.sidebar_mode,
            tabs,
            split_panes: None,
            show_home_button: true,
            omnibox_text,
            omnibox_focused: self.ui.omnibox_focused,
            active_profile_name: self.ui.active_profile_id.clone(),
            profile_switcher_open: self.ui.profile_switcher_open,
            profile_rows: vec![ProfileRowInput {
                id: self.ui.active_profile_id.clone(),
                name: self.ui.active_profile_id.clone(),
            }],
            profile_scroll_offset: 0,
            devtools_open: self.ui.devtools_open,
            devtools_active_tab: self.ui.devtools_active_tab,
            theme_dark: self.ui.theme_dark,
            revision: self.ui.revision,
        }
    }

    /// Build the current [`ControlRegistry`] covering all visible chrome controls for `live_tabs`.
    #[must_use]
    pub fn controls_with_tabs(
        &self,
        live_tabs: &[TabSnapshot],
        active_tab_id: Option<u64>,
    ) -> ControlRegistry {
        let input = self.layout_input_with_tabs(live_tabs, active_tab_id);
        let layout = compute_chrome_layout(&input, self.viewport_width, self.viewport_height);
        build_chrome_control_tree(&layout, &input)
    }

    /// Serialize the full `state://browser/ui` snapshot JSON payload including optional frame
    /// artifact identifiers.
    #[must_use]
    pub fn snapshot_with_artifacts(
        &self,
        live_tabs: &[TabSnapshot],
        active_tab_id: Option<u64>,
        can_go_back: bool,
        can_go_forward: bool,
        artifacts: Option<(String, String)>,
    ) -> Value {
        let input = self.layout_input_with_tabs(live_tabs, active_tab_id);
        let (w, h) = self.viewport();
        let layout = compute_chrome_layout(&input, w, h);
        let controls = build_chrome_control_tree(&layout, &input);
        let frame_id = format!("frame-ui-rev-{}-ep-{}", self.ui.revision, self.view_epoch);
        let elements: Vec<Value> = controls
            .nodes()
            .iter()
            .filter(|n| n.bounds.width > 0 && n.bounds.height > 0)
            .map(|n| {
                json!({
                    "id": self.format_handle(&n.id),
                    "role": n.role,
                    "x": n.bounds.x,
                    "y": n.bounds.y,
                    "width": n.bounds.width,
                    "height": n.bounds.height,
                })
            })
            .collect();
        let controls_arr = ordered_control_values(self, &controls);
        let mut payload = json!({
            "revision": self.ui.revision,
            "view_epoch": self.view_epoch,
            "attached": self.is_attached(),
            "viewport": {
                "width": w,
                "height": h,
            },
            "active_tab_id": active_tab_id,
            "can_go_back": can_go_back,
            "can_go_forward": can_go_forward,
            "frame_id": frame_id,
            "perception": {
                "element_count": elements.len(),
                "frame_id": frame_id,
            },
            "elements": elements,
            "state": &self.ui,
            "layout": layout,
            "controls": controls_arr,
        });
        if let Some((artifact_id, unmasked_artifact_id)) = artifacts
            && let Some(map) = payload.as_object_mut()
        {
            map.insert("artifact_id".to_owned(), Value::String(artifact_id));
            map.insert(
                "unmasked_artifact_id".to_owned(),
                Value::String(unmasked_artifact_id),
            );
        }
        payload
    }

    /// Resolve a [`ControlNode`] back to a concrete [`UiCommand`] using live tab identifiers.
    #[must_use]
    pub fn command_for_control_with_tabs(
        &self,
        node: &ControlNode,
        value: Option<&str>,
        live_tabs: &[TabSnapshot],
        active_tab_id: Option<u64>,
    ) -> Option<UiCommand> {
        let cmd = node.command.as_deref()?;
        match cmd {
            "tabs.activate" => {
                let tab_id = live_tabs
                    .iter()
                    .map(|s| s.tab_id)
                    .find(|id| opaque_control_id(node.window_id, &format!("tab:{id}")) == node.id)
                    .or(active_tab_id)?;
                Some(UiCommand::TabsActivate { tab_id })
            }
            "pane.focus" => {
                let tab_id = live_tabs
                    .iter()
                    .map(|s| s.tab_id)
                    .find(|id| {
                        opaque_control_id(node.window_id, &format!("content_pane:{id}")) == node.id
                    })
                    .or(active_tab_id)?;
                Some(UiCommand::PaneFocus { tab_id })
            }
            _ => self.command_for_control(node, value),
        }
    }

    /// Return the configured home URL for navigation commands.
    #[must_use]
    pub fn home_url(&self) -> &str {
        &self.ui.home_url
    }

    /// Update the live dark-theme preference in `UiState`.
    pub(crate) fn set_theme_dark(&mut self, dark: bool) {
        self.ui.theme_dark = dark;
    }

    /// Update the live home URL in `UiState`.
    pub(crate) fn set_home_url(&mut self, url: String) {
        self.ui.home_url = url;
    }

    /// Dispatch a [`UiCommand`] through [`CommandDispatcher`] for `actor`.
    ///
    /// # Errors
    /// Propagates any [`UiError`] returned by [`CommandDispatcher::dispatch`].
    pub fn dispatch_command(
        &mut self,
        command: &UiCommand,
        actor: ActorOrigin,
    ) -> Result<CommandOutcome, UiError> {
        let ui = std::mem::take(&mut self.ui);
        let mut dispatcher = CommandDispatcher::new(ui);
        let result = dispatcher.dispatch(command.clone(), actor);
        self.ui = dispatcher.handler().clone();
        result
    }

    /// Return the canonical browser menu entries backed by [`UiCommand`].
    #[must_use]
    pub fn menu_entries(&self) -> Vec<MenuEntry> {
        vec![
            MenuEntry {
                id: "file.new_tab".to_owned(),
                menu: "File".to_owned(),
                label: "New Tab".to_owned(),
                command: UiCommand::TabsCreate.canonical_name().to_owned(),
                shortcut: Some("Ctrl+T".to_owned()),
                enabled: true,
            },
            MenuEntry {
                id: "view.toggle_theme".to_owned(),
                menu: "View".to_owned(),
                label: "Toggle Theme".to_owned(),
                command: UiCommand::UiThemeToggle.canonical_name().to_owned(),
                shortcut: Some("Ctrl+Shift+D".to_owned()),
                enabled: true,
            },
            MenuEntry {
                id: "view.toggle_sidebar".to_owned(),
                menu: "View".to_owned(),
                label: "Toggle Sidebar".to_owned(),
                command: UiCommand::UiSidebarToggleMode.canonical_name().to_owned(),
                shortcut: Some("Ctrl+Shift+B".to_owned()),
                enabled: true,
            },
            MenuEntry {
                id: "view.toggle_devtools".to_owned(),
                menu: "View".to_owned(),
                label: "Toggle DevTools".to_owned(),
                command: UiCommand::DevToolsFocus.canonical_name().to_owned(),
                shortcut: Some("Ctrl+Shift+I".to_owned()),
                enabled: true,
            },
            MenuEntry {
                id: "profile.toggle_switcher".to_owned(),
                menu: "Profile".to_owned(),
                label: "Toggle Switcher".to_owned(),
                command: UiCommand::UiProfileSwitcherToggle
                    .canonical_name()
                    .to_owned(),
                shortcut: None,
                enabled: true,
            },
            MenuEntry {
                id: "control.human_takeover".to_owned(),
                menu: "Control".to_owned(),
                label: "Human Takeover".to_owned(),
                command: UiCommand::ControlTakeoverHuman.canonical_name().to_owned(),
                shortcut: None,
                enabled: self.ui.agent_active,
            },
        ]
    }

    /// Resolve a canonical menu entry identifier to its [`UiCommand`].
    #[must_use]
    pub fn command_for_menu_id(menu_id: &str) -> Option<UiCommand> {
        match menu_id {
            "file.new_tab" => Some(UiCommand::TabsCreate),
            "view.toggle_theme" => Some(UiCommand::UiThemeToggle),
            "view.toggle_sidebar" => Some(UiCommand::UiSidebarToggleMode),
            "view.toggle_devtools" => Some(UiCommand::DevToolsFocus),
            "profile.toggle_switcher" => Some(UiCommand::UiProfileSwitcherToggle),
            "control.human_takeover" => Some(UiCommand::ControlTakeoverHuman),
            _ => None,
        }
    }

    /// Resolve a normalized keyboard shortcut string to its canonical [`UiCommand`].
    #[must_use]
    pub fn command_for_shortcut(shortcut: &str) -> Option<UiCommand> {
        let normalized = shortcut.trim().to_ascii_lowercase();
        match normalized.as_str() {
            "ctrl+t" => Some(UiCommand::TabsCreate),
            "ctrl+shift+i" | "f12" => Some(UiCommand::DevToolsFocus),
            "ctrl+l" => Some(UiCommand::OmniboxFocus),
            "ctrl+shift+b" => Some(UiCommand::UiSidebarToggleMode),
            "alt+home" => Some(UiCommand::TabsNavigateHome),
            "ctrl+shift+d" => Some(UiCommand::UiThemeToggle),
            "ctrl+," => Some(UiCommand::AppOpenInternal {
                page: "settings".to_owned(),
            }),
            _ => None,
        }
    }

    /// Resolve a [`ControlNode`] back to a concrete [`UiCommand`].
    #[must_use]
    pub fn command_for_control(
        &self,
        node: &ControlNode,
        value: Option<&str>,
    ) -> Option<UiCommand> {
        let cmd = node.command.as_deref()?;
        match cmd {
            "tabs.create" => Some(UiCommand::TabsCreate),
            "tabs.navigate_home" => Some(UiCommand::TabsNavigateHome),
            "tabs.activate" => {
                let tab_id = self
                    .ui
                    .tabs
                    .iter()
                    .copied()
                    .find(|id| opaque_control_id(node.window_id, &format!("tab:{id}")) == node.id)
                    .or(self.ui.active_tab_id)?;
                Some(UiCommand::TabsActivate { tab_id })
            }
            "omnibox.focus" => match value {
                Some(text) => Some(UiCommand::OmniboxSubmit {
                    text: text.to_owned(),
                }),
                None => Some(UiCommand::OmniboxFocus),
            },
            "omnibox.submit" => Some(UiCommand::OmniboxSubmit {
                text: value.unwrap_or(&self.ui.omnibox_text).to_owned(),
            }),
            "ui.theme.toggle" => Some(UiCommand::UiThemeToggle),
            "app.open_internal" => Some(UiCommand::AppOpenInternal {
                page: value.unwrap_or("settings").to_owned(),
            }),
            "ui.sidebar.toggle_mode" => Some(UiCommand::UiSidebarToggleMode),
            "ui.profile_switcher.toggle" => Some(UiCommand::UiProfileSwitcherToggle),
            "profiles.switch" => Some(UiCommand::ProfilesSwitch {
                profile_id: value.unwrap_or(&self.ui.active_profile_id).to_owned(),
            }),
            "control.takeover_human" => Some(UiCommand::ControlTakeoverHuman),
            "devtools.select_tab" => {
                let tab = parse_devtools_tab_label(&node.name).unwrap_or(DevToolsTab::Dom);
                Some(UiCommand::DevToolsSelectTab { tab })
            }
            "devtools.focus" => Some(UiCommand::DevToolsFocus),
            "pane.focus" => {
                let tab_id = self
                    .ui
                    .tabs
                    .iter()
                    .copied()
                    .find(|id| {
                        opaque_control_id(node.window_id, &format!("content_pane:{id}")) == node.id
                    })
                    .or(self.ui.active_tab_id)?;
                Some(UiCommand::PaneFocus { tab_id })
            }
            _ => None,
        }
    }
}

/// Convert chrome [`ControlRegistry`] sensitive rectangles into presentation
/// [`SensitiveRect`]s, scaling outward with `floor`/`ceil` so no 1px unmasked fringe remains.
#[must_use]
pub fn ui_sensitive_rects_to_present(
    controls: &ControlRegistry,
    scale_factor: f32,
) -> Vec<SensitiveRect> {
    let scale = if scale_factor.is_finite() && scale_factor > 0.0 {
        scale_factor
    } else {
        1.0
    };
    controls
        .sensitive_rects()
        .into_iter()
        .map(|entry| {
            let x0 = (entry.rect.x as f32 * scale).floor().max(0.0) as u32;
            let y0 = (entry.rect.y as f32 * scale).floor().max(0.0) as u32;
            let x1 = (entry.rect.x.saturating_add(entry.rect.width) as f32 * scale)
                .ceil()
                .max(x0 as f32) as u32;
            let y1 = (entry.rect.y.saturating_add(entry.rect.height) as f32 * scale)
                .ceil()
                .max(y0 as f32) as u32;
            let reason = match entry.reason {
                UiSensitiveReason::PasswordInput => SensitiveReason::PasswordInput,
                UiSensitiveReason::PasswordManagerField
                | UiSensitiveReason::SyncSecret
                | UiSensitiveReason::AiByokKey
                | UiSensitiveReason::SensitiveOmniboxToken
                | UiSensitiveReason::HostPolicyRule => SensitiveReason::HostPolicyRule,
            };
            SensitiveRect {
                rect: DamageRect {
                    x: x0,
                    y: y0,
                    width: x1.saturating_sub(x0),
                    height: y1.saturating_sub(y0),
                },
                reason,
            }
        })
        .collect()
}

fn ordered_control_values(ui: &HostUiState, controls: &ControlRegistry) -> Vec<Value> {
    controls
        .nodes()
        .iter()
        .map(|node| {
            let handle = ui.format_handle(&node.id);
            let mut obj = serde_json::to_value(node).unwrap_or_else(|_| json!({}));
            if let Some(map) = obj.as_object_mut() {
                map.insert("id".to_owned(), Value::String(handle.clone()));
                map.insert("handle".to_owned(), Value::String(handle));
            }
            obj
        })
        .collect()
}

fn parse_devtools_tab_label(label: &str) -> Option<DevToolsTab> {
    DevToolsTab::ALL
        .into_iter()
        .find(|tab| tab.label().eq_ignore_ascii_case(label))
}

/// Strip `user:pass@` credentials from `http://` and `https://` URLs while preserving
/// scheme, host, port, path, query, and fragment.
pub(crate) fn strip_url_credentials(url: &str) -> String {
    let scheme_len = if url.len() >= 8 && url[..8].eq_ignore_ascii_case("https://") {
        8
    } else if url.len() >= 7 && url[..7].eq_ignore_ascii_case("http://") {
        7
    } else {
        return url.to_owned();
    };
    let scheme = &url[..scheme_len];
    let rest = &url[scheme_len..];
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    let tail = &rest[authority_end..];
    let Some(at_pos) = authority.rfind('@') else {
        return url.to_owned();
    };
    let host_and_port = &authority[at_pos + 1..];
    format!("{scheme}{host_and_port}{tail}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strip_url_credentials_removes_userinfo_from_http_and_https() {
        assert_eq!(
            strip_url_credentials("https://user:pass@example.test:8443/path?q=1#frag"),
            "https://example.test:8443/path?q=1#frag"
        );
        assert_eq!(
            strip_url_credentials("http://alice@example.org/"),
            "http://example.org/"
        );
        assert_eq!(
            strip_url_credentials("https://user:p@ss@example.com/a"),
            "https://example.com/a"
        );
        assert_eq!(
            strip_url_credentials("https://example.com/user@domain"),
            "https://example.com/user@domain"
        );
        assert_eq!(
            strip_url_credentials("browsr://settings"),
            "browsr://settings"
        );
        assert_eq!(
            strip_url_credentials("user:pass@example.com — Inbox"),
            "user:pass@example.com — Inbox"
        );
    }

    #[test]
    fn layout_input_with_tabs_strips_credentials_from_default_tab_title() {
        use axp_browser_proto::{DiscardBlockers, TabLifecycleState};

        let ui = HostUiState::default();
        let snap = TabSnapshot {
            tab_id: 7,
            profile_id: "default".to_owned(),
            root_frame_id: 10,
            origin_id: 1,
            document_epoch: 1,
            url: "https://secret_user:secret_pass@host.test/dashboard".to_owned(),
            mutation_seq: 0,
            cursor: 0,
            control_generation: 0,
            control_owner: ControlOwner::Human,
            revision: 1,
            lifecycle_state: TabLifecycleState::Active,
            discard_blockers: DiscardBlockers::default(),
        };
        let input = ui.layout_input_with_tabs(&[snap], Some(7));
        assert_eq!(input.tabs.len(), 1);
        assert_eq!(input.tabs[0].title, "https://host.test/dashboard");
        assert!(!input.tabs[0].title.contains("secret_user"));
        assert!(!input.tabs[0].title.contains("secret_pass"));
    }
}
