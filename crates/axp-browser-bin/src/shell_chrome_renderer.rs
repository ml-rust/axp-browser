//! Real `axp-browser-shell` vector chrome painter wired into `axp-browser-host`
//! `browser.capture` (`--target window` and `--target chrome`) when compiled with
//! the `desktop` feature.

use std::sync::Arc;

use axp_browser_host::{ChromeFrameRenderRequest, ChromeFrameRenderer, HostError};
use axp_browser_proto::ThemePreference;
use axp_browser_shell::{
    ShellState, TextInputState, ThemeMode, UiInteractionState, render_browser_frame_scaled,
    strip_url_credentials,
};

/// [`ChromeFrameRenderer`] backed by `axp_browser_shell::render_browser_frame_scaled`.
#[derive(Debug, Default)]
pub(crate) struct ShellChromeFrameRenderer;

/// Construct a shared [`ShellChromeFrameRenderer`] handle for [`axp_browser_host::BrowserServerOptions`].
#[must_use]
pub(crate) fn shell_chrome_frame_renderer() -> Arc<dyn ChromeFrameRenderer> {
    Arc::new(ShellChromeFrameRenderer)
}

impl ChromeFrameRenderer for ShellChromeFrameRenderer {
    fn render_chrome_frame(
        &self,
        req: &ChromeFrameRenderRequest<'_>,
    ) -> Result<Vec<u8>, HostError> {
        let state = build_shell_state(req.layout_input);
        let interaction = UiInteractionState::settled_for(&state);
        let (_layout, rgba) = render_browser_frame_scaled(
            &state,
            &interaction,
            req.width,
            req.height,
            1.0,
            req.web_pane,
        )
        .map_err(|err| HostError::Server(format!("shell chrome render failed: {err}")))?;
        Ok(rgba)
    }
}

fn build_shell_state(input: &axp_browser_ui::LayoutInput) -> ShellState {
    let profile_id = if input.active_profile_name.trim().is_empty() {
        "default"
    } else {
        input.active_profile_name.as_str()
    };
    let active_tab = input
        .tabs
        .iter()
        .find(|t| t.active)
        .or_else(|| input.tabs.first());
    let initial_url = active_tab.map(|t| strip_url_credentials(&t.url));
    let mut state = ShellState::new(profile_id, initial_url.as_deref());
    state.sidebar_mode = input.sidebar_mode;
    state.theme_mode = if input.theme_dark {
        ThemeMode::Dark
    } else {
        ThemeMode::Light
    };
    state.settings.theme = if input.theme_dark {
        ThemePreference::Dark
    } else {
        ThemePreference::Light
    };
    state.settings.show_home_button = input.show_home_button;
    state.devtools.open = input.devtools_open;
    state.devtools.active_tab = input.devtools_active_tab;

    let tab_tuples: Vec<(u64, String, String)> = input
        .tabs
        .iter()
        .map(|tab| {
            (
                tab.tab_id,
                tab.title.clone(),
                strip_url_credentials(&tab.url),
            )
        })
        .collect();
    let active_tab_id = active_tab.map(|tab| tab.tab_id);
    state.apply_host_tab_sync(&tab_tuples, active_tab_id);

    if let Some(ws) = state.active_workspace_mut() {
        for tab in &mut ws.tabs {
            if let Some(src) = input.tabs.iter().find(|t| t.tab_id == tab.tab_id) {
                tab.agent_active = src.agent_active;
            }
        }
    }

    let omnibox_text = strip_url_credentials(&input.omnibox_text);
    if !omnibox_text.is_empty()
        && !omnibox_text.eq_ignore_ascii_case("about:blank")
        && !omnibox_text.eq_ignore_ascii_case("browsr://home")
    {
        state.omnibox.text = omnibox_text.clone();
        state.omnibox.input = TextInputState::with_text(omnibox_text);
    }
    state.omnibox.focused = input.omnibox_focused;
    state
}
