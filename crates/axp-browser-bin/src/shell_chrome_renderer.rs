//! Real `axp-browser-shell` vector chrome painter wired into `axp-browser-host`
//! `browser.capture` (`--target window` and `--target chrome`) when compiled with
//! the `desktop` feature.

use std::sync::Arc;

use axp_browser_host::{ChromeFrameRenderRequest, ChromeFrameRenderer, HostError};
use axp_browser_proto::ThemePreference;
use axp_browser_shell::{
    ProfileContainer, ProfileMeta, ShellState, SplitAxis, SplitNode, TextInputState, ThemeMode,
    UiInteractionState, Workspace, derive_initials, derive_tint_rgb,
    render_browser_chrome_only_scaled, render_browser_frame_scaled, strip_url_credentials,
};

const DEFAULT_PROFILE_ACCENT_RGB: [u8; 3] = [0x1C, 0x7C, 0x74];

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
        let (_layout, rgba) = if req.include_web_pane {
            render_browser_frame_scaled(
                &state,
                &interaction,
                req.width,
                req.height,
                req.scale,
                req.web_pane,
            )
        } else {
            render_browser_chrome_only_scaled(
                &state,
                &interaction,
                req.width,
                req.height,
                req.scale,
            )
        }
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
    state.profile_switcher.open = input.profile_switcher_open;
    state.profile_switcher.scroll_offset = input.profile_scroll_offset;
    sync_profile_rows(&mut state, &input.profile_rows);

    let tab_tuples: Vec<(u64, String, String)> = input
        .tabs
        .iter()
        .map(|tab| {
            let clean_url = strip_url_credentials(&tab.url);
            let clean_title = strip_url_credentials(tab.title.trim());
            let title = if clean_title.is_empty() {
                clean_url.clone()
            } else {
                clean_title
            };
            (tab.tab_id, title, clean_url)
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
        ws.split_layout = input
            .split_panes
            .as_deref()
            .and_then(build_split_node_from_panes);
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

fn sync_profile_rows(state: &mut ShellState, rows: &[axp_browser_ui::ProfileRowInput]) {
    let tint_rgb = derive_tint_rgb(DEFAULT_PROFILE_ACCENT_RGB);
    for row in rows {
        if let Some(existing) = state.profiles.iter_mut().find(|p| p.meta.id == row.id) {
            existing.meta.display_name = row.name.clone();
            existing.meta.initials = derive_initials(&row.name);
        } else {
            state.profiles.push(ProfileContainer {
                meta: ProfileMeta::preset(
                    &row.id,
                    &row.name,
                    &derive_initials(&row.name),
                    DEFAULT_PROFILE_ACCENT_RGB,
                    tint_rgb,
                    false,
                ),
                workspaces: vec![Workspace {
                    id: "main".to_owned(),
                    name: "Main".to_owned(),
                    tabs: Vec::new(),
                    active_tab_id: None,
                    split_layout: None,
                }],
                active_workspace_id: "main".to_owned(),
            });
        }
    }
}

fn build_split_node_from_panes(panes: &[(u64, axp_browser_ui::PixelRect)]) -> Option<SplitNode> {
    let (first_id, first_rect) = *panes.first()?;
    if panes.len() < 2 {
        return None;
    }
    let mut tree = SplitNode::Leaf { tab_id: first_id };
    let mut prev_rect = first_rect;
    for &(tab_id, rect) in &panes[1..] {
        let dx = i64::from(rect.x).abs_diff(i64::from(prev_rect.x));
        let dy = i64::from(rect.y).abs_diff(i64::from(prev_rect.y));
        let (axis, ratio) = if dx >= dy {
            let total = prev_rect.width.saturating_add(rect.width).max(1);
            (SplitAxis::Horizontal, prev_rect.width as f32 / total as f32)
        } else {
            let total = prev_rect.height.saturating_add(rect.height).max(1);
            (SplitAxis::Vertical, prev_rect.height as f32 / total as f32)
        };
        tree = SplitNode::Split {
            axis,
            ratio: SplitNode::clamp_ratio(ratio),
            first: Box::new(tree),
            second: Box::new(SplitNode::Leaf { tab_id }),
        };
        let x0 = prev_rect.x.min(rect.x);
        let y0 = prev_rect.y.min(rect.y);
        let x1 = prev_rect
            .x
            .saturating_add(prev_rect.width)
            .max(rect.x.saturating_add(rect.width));
        let y1 = prev_rect
            .y
            .saturating_add(prev_rect.height)
            .max(rect.y.saturating_add(rect.height));
        prev_rect = axp_browser_ui::PixelRect {
            x: x0,
            y: y0,
            width: x1.saturating_sub(x0),
            height: y1.saturating_sub(y0),
        };
    }
    Some(tree)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axp_browser_ui::{LayoutInput, PixelRect, ProfileRowInput, TabLayoutItem};

    fn layout_for_url(url: &str, title: &str) -> LayoutInput {
        LayoutInput {
            window_id: 1,
            show_home_button: true,
            omnibox_text: url.to_owned(),
            tabs: vec![TabLayoutItem {
                tab_id: 1,
                title: title.to_owned(),
                url: url.to_owned(),
                active: true,
                agent_active: false,
            }],
            ..LayoutInput::default()
        }
    }

    #[test]
    fn tab_title_and_rendered_captures_never_leak_url_credentials() {
        let cred_url = "https://alice:s3cr3t@host.example/app";
        let clean_url = "https://host.example/app";
        let renderer = ShellChromeFrameRenderer;

        for title in [cred_url, ""] {
            let cred_input = layout_for_url(cred_url, title);
            let clean_input = layout_for_url(clean_url, clean_url);

            let state = build_shell_state(&cred_input);
            let active = state.active_tab().expect("active tab");
            assert_eq!(active.title, clean_url);
            assert_eq!(active.url, clean_url);
            assert!(!active.title.contains("alice"));
            assert!(!active.title.contains("s3cr3t"));

            for include_web_pane in [false, true] {
                let cred_rgba = renderer
                    .render_chrome_frame(&ChromeFrameRenderRequest {
                        width: 960,
                        height: 600,
                        scale: 1.0,
                        include_web_pane,
                        layout_input: &cred_input,
                        web_pane: None,
                    })
                    .expect("render cred frame");
                let clean_rgba = renderer
                    .render_chrome_frame(&ChromeFrameRenderRequest {
                        width: 960,
                        height: 600,
                        scale: 1.0,
                        include_web_pane,
                        layout_input: &clean_input,
                        web_pane: None,
                    })
                    .expect("render clean frame");
                assert_eq!(
                    cred_rgba, clean_rgba,
                    "credential-bearing URL must render identically to stripped URL (include_web_pane={include_web_pane})"
                );
            }
        }
    }

    #[test]
    fn build_shell_state_copies_profile_switcher_and_split_panes() {
        let mut input = layout_for_url("https://example.test", "Example");
        input.tabs.push(TabLayoutItem {
            tab_id: 2,
            title: "Second".to_owned(),
            url: "https://second.test".to_owned(),
            active: false,
            agent_active: false,
        });
        input.profile_switcher_open = true;
        input.profile_scroll_offset = 1;
        input.profile_rows = vec![
            ProfileRowInput {
                id: "default".to_owned(),
                name: "Default".to_owned(),
            },
            ProfileRowInput {
                id: "work".to_owned(),
                name: "Work".to_owned(),
            },
        ];
        input.split_panes = Some(vec![
            (
                1,
                PixelRect {
                    x: 240,
                    y: 52,
                    width: 520,
                    height: 748,
                },
            ),
            (
                2,
                PixelRect {
                    x: 760,
                    y: 52,
                    width: 520,
                    height: 748,
                },
            ),
        ]);
        let state = build_shell_state(&input);
        assert!(state.profile_switcher.open);
        assert_eq!(state.profile_switcher.scroll_offset, 1);
        assert!(state.profiles.iter().any(|p| p.meta.id == "work"));
        assert!(
            state
                .active_workspace()
                .and_then(|ws| ws.split_layout.as_ref())
                .is_some()
        );
    }

    #[test]
    fn renderer_honors_hidpi_scale_and_chrome_only_on_browsr_urls() {
        let input = layout_for_url("browsr://home", "Home");
        let renderer = ShellChromeFrameRenderer;
        let window_rgba = renderer
            .render_chrome_frame(&ChromeFrameRenderRequest {
                width: 960,
                height: 600,
                scale: 1.0,
                include_web_pane: true,
                layout_input: &input,
                web_pane: None,
            })
            .expect("window render");
        let chrome_rgba = renderer
            .render_chrome_frame(&ChromeFrameRenderRequest {
                width: 960,
                height: 600,
                scale: 1.0,
                include_web_pane: false,
                layout_input: &input,
                web_pane: None,
            })
            .expect("chrome render");
        assert_ne!(window_rgba, chrome_rgba);

        let hidpi_rgba = renderer
            .render_chrome_frame(&ChromeFrameRenderRequest {
                width: 1280,
                height: 800,
                scale: 2.0,
                include_web_pane: false,
                layout_input: &input,
                web_pane: None,
            })
            .expect("hidpi render");
        assert_eq!(hidpi_rgba.len(), 1280 * 800 * 4);
    }
}
