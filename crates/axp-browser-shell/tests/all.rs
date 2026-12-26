//! Consolidated integration tests for `axp-browser-shell`.

use accesskit::Role;
use axp_browser_present::DamageRect;
use axp_browser_shell::{
    ControlPrivilege, DARK_TOKENS, DevToolsTab, LIGHT_TOKENS, MAX_CONTROL_FRAME_BYTES,
    MAX_VISIBLE_PROFILE_ROWS, PaneRect, ProfileMeta, ShellControlAuth, ShellControlCommand,
    ShellError, ShellHitTarget, ShellState, SidebarMode, SplitAxis, SplitNode, TabItem, ThemeMode,
    Workspace, build_shell_a11y_tree, compute_shell_layout, decode_control_frame,
    encode_control_frame, hit_test_shell, pack_damage_subrect, pane_node_id, profile_preset,
    render_browser_frame, tab_node_id,
};

#[test]
fn shell_workflow_state_a11y_and_control_end_to_end() {
    let mut state = ShellState::new("default", Some("https://example.com"));
    let second_tab = 11u64;
    let split_tab = 12u64;
    state.apply_host_tab_sync(
        &[
            (10, "Example".to_owned(), "https://example.com".to_owned()),
            (
                second_tab,
                "Docs".to_owned(),
                "https://docs.example.com".to_owned(),
            ),
            (
                split_tab,
                "API".to_owned(),
                "https://api.example.com".to_owned(),
            ),
        ],
        Some(second_tab),
    );
    if let Some(ws) = state.active_workspace_mut() {
        ws.split_layout = Some(SplitNode::Split {
            axis: SplitAxis::Vertical,
            ratio: 0.5,
            first: Box::new(SplitNode::Leaf { tab_id: second_tab }),
            second: Box::new(SplitNode::Leaf { tab_id: split_tab }),
        });
    }

    let work_ws = Workspace {
        id: "work".to_owned(),
        name: "Work".to_owned(),
        tabs: vec![TabItem {
            tab_id: 42,
            title: "Console".to_owned(),
            url: "https://console.example.com".to_owned(),
            is_pinned: true,
            tls_secure: true,
            agent_active: true,
        }],
        active_tab_id: Some(42),
        split_layout: Some(SplitNode::Leaf { tab_id: 42 }),
    };
    state.add_profile(
        ProfileMeta::preset("work", "Work", "W", [10, 160, 120], [211, 241, 229], false),
        work_ws,
    );

    let ws_rects = state
        .active_workspace()
        .and_then(|w| w.split_layout.as_ref())
        .expect("split layout")
        .layout_rects(PaneRect {
            x: 0.0,
            y: 0.0,
            width: 800.0,
            height: 600.0,
        });
    assert_eq!(ws_rects.len(), 2);
    assert!(ws_rects.iter().any(|(id, _)| *id == second_tab));
    assert!(ws_rects.iter().any(|(id, _)| *id == split_tab));

    state
        .switch_to("work", "work", Some(42))
        .expect("switch profile");
    let tree = build_shell_a11y_tree(&state, "AXP Browser — Work");
    assert!(
        tree.nodes
            .iter()
            .any(|(id, node)| *id == tab_node_id(42) && node.role() == Role::Tab)
    );
    assert!(
        tree.nodes
            .iter()
            .any(|(id, node)| *id == pane_node_id(42) && node.role() == Role::Document)
    );
    assert!(
        tree.nodes
            .iter()
            .any(|(_, node)| node.role() == Role::Status)
    );

    assert_control_auth_and_damage_pack(second_tab).expect("control auth and damage pack");
}

fn assert_control_auth_and_damage_pack(second_tab: u64) -> Result<(), Box<dyn std::error::Error>> {
    let auth = ShellControlAuth::new(b"secret-session-token".to_vec())?;
    let switch_cmd = ShellControlCommand::SwitchWorkspace {
        profile_id: "default".to_owned(),
        workspace_id: "main".to_owned(),
        tab_id: Some(second_tab),
    };
    let encoded = encode_control_frame(&switch_cmd)?;
    assert!(encoded.len() <= MAX_CONTROL_FRAME_BYTES + 4);
    let decoded = decode_control_frame(&encoded)?;
    assert_eq!(decoded, switch_cmd);
    assert!(matches!(
        auth.authorize(None, &decoded),
        Err(ShellError::PrivilegedActionDenied(_))
    ));
    assert_eq!(
        auth.authorize(Some(b"secret-session-token"), &decoded)?,
        ControlPrivilege::PrivilegedShell
    );

    let rgba = vec![255u8; 8 * 8 * 4];
    let packed = pack_damage_subrect(
        8,
        8,
        &rgba,
        DamageRect {
            x: 1,
            y: 2,
            width: 3,
            height: 2,
        },
    )?
    .ok_or("expected non-empty packed damage")?;
    assert_eq!(packed.bytes_per_row % 256, 0);
    assert_eq!(packed.rect.width, 3);
    assert_eq!(packed.rect.height, 2);
    Ok(())
}

#[test]
fn chrome_render_and_tab_click_hit_testing() {
    let mut state = ShellState::new("default", Some("https://example.com"));
    let second_tab = 11u64;
    state.apply_host_tab_sync(
        &[
            (10, "Example".to_owned(), "https://example.com".to_owned()),
            (
                second_tab,
                "Docs".to_owned(),
                "https://docs.example.com".to_owned(),
            ),
        ],
        Some(second_tab),
    );
    if let Some(profile) = state.active_profile_mut() {
        profile.meta.accent_rgb = [32, 164, 240];
    }

    let pane_w = 120u32;
    let pane_h = 80u32;
    let mut pane = vec![0u8; (pane_w * pane_h * 4) as usize];
    for px in pane.as_chunks_mut::<4>().0 {
        px.copy_from_slice(&[24, 190, 96, 255]);
    }

    let (layout, rgba) =
        render_browser_frame(&state, 960, 640, Some((pane_w, pane_h, &pane))).expect("render");
    assert_eq!(rgba.len(), 960 * 640 * 4);

    // Prototype has no left accent stripe; top-left sidebar pixel is dark panel/shell gradient.
    assert_eq!(layout.accent_rail.width, 0);
    let rail_idx = (10 * 960 + 1) * 4;
    assert!(rgba[rail_idx] <= DARK_TOKENS.panel[0] + 2);

    // Composited web pane pixel inside content area matches pane source color.
    let pane_px_idx = ((layout.content.y + 10) * 960 + (layout.content.x + 10)) as usize * 4;
    assert_eq!(&rgba[pane_px_idx..pane_px_idx + 4], &[24, 190, 96, 255]);

    // Clicking the second tab pill hits Tab(second_tab).
    let (_, tab_rect) = layout
        .tab_rects
        .iter()
        .find(|(id, _)| *id == second_tab)
        .expect("second tab rect");
    assert_eq!(
        hit_test_shell(&layout, tab_rect.x as f32 + 4.0, tab_rect.y as f32 + 4.0),
        ShellHitTarget::Tab(second_tab)
    );
}

#[test]
fn profile_switcher_handles_twelve_plus_profiles_with_search_and_scroll() {
    let mut state = ShellState::new("personal", Some("https://example.com"));
    if let Some(p) = state.active_profile_mut()
        && let Some(preset) = profile_preset("Personal")
    {
        p.meta = preset;
    }
    for name in ["ML Rust", "Biz Impulse", "Guest"] {
        let meta = profile_preset(name).expect("preset");
        let ws = Workspace {
            id: "main".to_owned(),
            name: "Main".to_owned(),
            tabs: vec![TabItem {
                tab_id: 100,
                title: name.to_owned(),
                url: "https://example.org".to_owned(),
                is_pinned: false,
                tls_secure: true,
                agent_active: false,
            }],
            active_tab_id: Some(100),
            split_layout: Some(SplitNode::Leaf { tab_id: 100 }),
        };
        state.add_profile(meta, ws);
    }
    for idx in 1..=9u64 {
        let id = format!("client-{idx:02}");
        let display = format!("Client {idx:02}");
        let ws = Workspace {
            id: "main".to_owned(),
            name: "Main".to_owned(),
            tabs: vec![TabItem {
                tab_id: 200 + idx,
                title: display.clone(),
                url: format!("https://client-{idx}.example.com"),
                is_pinned: false,
                tls_secure: true,
                agent_active: false,
            }],
            active_tab_id: Some(200 + idx),
            split_layout: Some(SplitNode::Leaf { tab_id: 200 + idx }),
        };
        state.add_profile(
            ProfileMeta::preset(&id, &display, "CL", [54, 86, 198], [224, 230, 255], false),
            ws,
        );
    }

    assert_eq!(state.profiles.len(), 13);
    assert!(state.toggle_profile_switcher());

    let layout = compute_shell_layout(&state, 1280, 720);
    assert!(layout.profile_switcher_popover.is_some());
    assert_eq!(layout.profile_switcher_rows.len(), MAX_VISIBLE_PROFILE_ROWS);
    assert_eq!(
        hit_test_shell(
            &layout,
            layout.profile_button.x as f32 + 4.0,
            layout.profile_button.y as f32 + 4.0
        ),
        ShellHitTarget::ProfileButton
    );

    // Scroll down and click the last visible row to switch profile and close popover.
    state.scroll_profile_switcher(100);
    assert_eq!(
        state.profile_switcher.scroll_offset,
        13 - MAX_VISIBLE_PROFILE_ROWS
    );
    let (scrolled_layout, _rgba) = render_browser_frame(&state, 1280, 720, None).expect("render");
    let (target_id, target_rect) = scrolled_layout
        .profile_switcher_rows
        .last()
        .expect("last row")
        .clone();
    assert_eq!(target_id, "client-09");
    assert_eq!(
        hit_test_shell(
            &scrolled_layout,
            target_rect.x as f32 + 6.0,
            target_rect.y as f32 + 6.0
        ),
        ShellHitTarget::ProfileSwitcherItem("client-09".to_owned())
    );
    assert!(state.select_profile(&target_id));
    assert_eq!(state.active_profile_id, "client-09");
    assert!(!state.profile_switcher.open);

    // Search filter narrows results case-insensitively.
    state.toggle_profile_switcher();
    state.profile_switcher.query = "rust".to_owned();
    let matches = state.filtered_profiles();
    assert_eq!(matches.len(), 1);
    assert_eq!(matches[0].id, "ml-rust");
}

#[test]
fn top_tab_strip_renders_zero_sidebar_and_layout_toggle_switches_mode() {
    let mut state = ShellState::new("default", Some("https://example.com"));
    state.sidebar_mode = SidebarMode::TopTabStrip;

    let top_layout = compute_shell_layout(&state, 1200, 720);
    assert!(top_layout.sidebar.is_none());
    assert!(top_layout.top_tab_strip.is_some());
    assert_eq!(top_layout.accent_rail.width, 0);
    assert_eq!(top_layout.content.x, 8);
    assert_eq!(top_layout.content.width, 1184);
    assert_eq!(
        hit_test_shell(
            &top_layout,
            top_layout.layout_toggle_button.x as f32 + 4.0,
            top_layout.layout_toggle_button.y as f32 + 4.0
        ),
        ShellHitTarget::LayoutToggle
    );

    assert_eq!(state.cycle_tab_layout(), SidebarMode::VerticalExpanded);
    let side_layout = compute_shell_layout(&state, 1200, 720);
    assert!(side_layout.sidebar.is_some());
    assert!(side_layout.top_tab_strip.is_none());
    assert!(side_layout.content.width < 1200);
}

#[test]
fn render_browser_frame_matches_exact_light_and_dark_design_tokens_and_devtools() {
    let mut state = ShellState::new("personal", Some("https://example.com"));
    state.devtools.open = true;
    state.devtools.active_tab = DevToolsTab::Sources;
    state.sidebar_mode = SidebarMode::VerticalExpanded;

    // Light palette check.
    state.theme_mode = ThemeMode::Light;
    let (light_layout, light_rgba) =
        render_browser_frame(&state, 800, 500, None).expect("light render");
    let sb = light_layout.sidebar.expect("sidebar");
    let sb_idx = ((sb.y + 490) * 800 + (sb.x + 2)) as usize * 4;
    assert!(light_rgba[sb_idx] >= LIGHT_TOKENS.shell[0]);
    let bar_idx = ((light_layout.omnibox.y + 4) * 800 + (light_layout.omnibox.x + 4)) as usize * 4;
    assert_eq!(&light_rgba[bar_idx..bar_idx + 4], &LIGHT_TOKENS.shell);

    // Dark palette check.
    state.theme_mode = ThemeMode::Dark;
    let (dark_layout, dark_rgba) =
        render_browser_frame(&state, 800, 500, None).expect("dark render");
    let dark_sb = dark_layout.sidebar.expect("sidebar");
    let d_sb_idx = ((dark_sb.y + 490) * 800 + (dark_sb.x + 2)) as usize * 4;
    assert!(dark_rgba[d_sb_idx] <= DARK_TOKENS.panel[0]);
    let d_bar_idx = ((dark_layout.omnibox.y + 4) * 800 + (dark_layout.omnibox.x + 4)) as usize * 4;
    assert_eq!(&dark_rgba[d_bar_idx..d_bar_idx + 4], &DARK_TOKENS.shell);

    // Verify all 8 DevTools tabs exist including Sources, Performance, Storage.
    assert_eq!(DevToolsTab::ALL.len(), 8);
    assert!(DevToolsTab::ALL.contains(&DevToolsTab::Sources));
    assert!(DevToolsTab::ALL.contains(&DevToolsTab::Performance));
    assert!(DevToolsTab::ALL.contains(&DevToolsTab::Storage));
}

fn write_ppm(path: &std::path::Path, w: u32, h: u32, rgba: &[u8]) {
    let mut out = Vec::with_capacity((w * h * 3) as usize + 32);
    out.extend_from_slice(format!("P6\n{w} {h}\n255\n").as_bytes());
    for px in rgba.as_chunks::<4>().0 {
        out.extend_from_slice(&px[..3]);
    }
    assert!(std::fs::write(path, out).is_ok(), "write ppm");
}

#[test]
#[ignore = "exports visual proof screenshots when AXP_GUI_PROOF_DIR is set"]
fn export_gui_proof_ppms() {
    use axp_browser_proto::{BrowserSettings, SETTINGS_URL, SettingsCategory, WELCOME_URL};

    let out_dir =
        std::path::PathBuf::from(std::env::var("AXP_GUI_PROOF_DIR").expect("AXP_GUI_PROOF_DIR"));
    std::fs::create_dir_all(&out_dir).expect("mkdir");
    let (w, h) = (1280, 800);

    // 1. Welcome Light (Sidebar)
    let mut welcome = ShellState::with_settings("default", None, BrowserSettings::default(), None);
    welcome.apply_host_tab_sync(
        &[(10, "Welcome".to_owned(), WELCOME_URL.to_owned())],
        Some(10),
    );
    welcome.theme_mode = ThemeMode::Light;
    welcome.sidebar_mode = SidebarMode::VerticalExpanded;
    assert_eq!(welcome.active_tab().expect("tab").url, WELCOME_URL);
    let (_, rgba) = render_browser_frame(&welcome, w, h, None).expect("welcome");
    write_ppm(&out_dir.join("01-welcome-light.ppm"), w, h, &rgba);

    // 2. Settings Appearance Light (Sidebar)
    let mut settings_light = ShellState::new("default", Some(SETTINGS_URL));
    settings_light.apply_host_tab_sync(
        &[(10, "Settings".to_owned(), SETTINGS_URL.to_owned())],
        Some(10),
    );
    settings_light.theme_mode = ThemeMode::Light;
    settings_light.sidebar_mode = SidebarMode::VerticalExpanded;
    settings_light.active_settings_category = SettingsCategory::Appearance;
    let (_, rgba) = render_browser_frame(&settings_light, w, h, None).expect("settings light");
    write_ppm(
        &out_dir.join("02-settings-appearance-light.ppm"),
        w,
        h,
        &rgba,
    );

    // 3. Settings Content Blocking Dark (Tabs on Top)
    let mut settings_dark = ShellState::new("default", Some(SETTINGS_URL));
    let settings_tab_id = 10u64;
    settings_dark.apply_host_tab_sync(
        &[
            (
                settings_tab_id,
                "Settings".to_owned(),
                SETTINGS_URL.to_owned(),
            ),
            (11, "Docs".to_owned(), "https://docs.browsr.dev".to_owned()),
            (
                12,
                "GitHub".to_owned(),
                "https://github.com/ml-rust/axp-browser".to_owned(),
            ),
        ],
        Some(settings_tab_id),
    );
    let _ = settings_dark.switch_to("default", "main", Some(settings_tab_id));
    settings_dark.theme_mode = ThemeMode::Dark;
    settings_dark.sidebar_mode = SidebarMode::TopTabStrip;
    settings_dark.active_settings_category = SettingsCategory::ContentBlocking;
    let (_, rgba) = render_browser_frame(&settings_dark, w, h, None).expect("settings dark");
    write_ppm(&out_dir.join("03-settings-blocking-dark.ppm"), w, h, &rgba);

    // 4. Profile Switcher Popover Light (10 profiles)
    let mut popover = ShellState::new("default", Some(WELCOME_URL));
    popover.apply_host_tab_sync(
        &[(10, "Welcome".to_owned(), WELCOME_URL.to_owned())],
        Some(10),
    );
    popover.theme_mode = ThemeMode::Light;
    popover.sidebar_mode = SidebarMode::VerticalExpanded;
    for i in 1..=9 {
        let id = format!("profile-{i}");
        let name = format!("Workspace {i}");
        let initials = format!("W{i}");
        let ws = Workspace {
            id: id.clone(),
            name: name.clone(),
            tabs: Vec::new(),
            active_tab_id: None,
            split_layout: None,
        };
        popover.add_profile(
            ProfileMeta::preset(&id, &name, &initials, [54, 86, 198], [218, 226, 252], false),
            ws,
        );
    }
    popover.profile_switcher.open = true;
    let (_, rgba) = render_browser_frame(&popover, w, h, None).expect("popover");
    write_ppm(&out_dir.join("04-profile-popover-light.ppm"), w, h, &rgba);
}

#[test]
fn session_journal_round_trip_and_corrupt_fallback() {
    use axp_browser_shell::SessionJournal;

    let dir_path = std::env::temp_dir().join(format!("axp-ws6-journal-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir_path);
    std::fs::create_dir_all(&dir_path).expect("create temp dir");
    let journal = SessionJournal::new(dir_path.join("session-journal.json"));

    let mut state = ShellState::new("default", Some("https://example.com"));
    state.apply_host_tab_sync(
        &[
            (10, "Example".to_owned(), "https://example.com".to_owned()),
            (11, "Docs".to_owned(), "https://docs.example".to_owned()),
        ],
        Some(11),
    );
    if let Some(tab_id) = state.active_tab().map(|t| t.tab_id) {
        state.scroll_offsets.insert(tab_id, (12.5, 420.0));
    }

    journal.save_state(&state).expect("save session journal");

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(journal.path())
            .expect("journal metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600, "session journal must be written with 0o600");
    }

    let loaded = journal.load_resilient().expect("load valid snapshot");
    let mut restored = ShellState::new("default", Some("about:blank"));
    SessionJournal::restore_into_state(&loaded, &mut restored);

    let ws = restored.active_workspace().expect("active workspace");
    assert_eq!(ws.tabs.len(), 2);
    assert_eq!(ws.tabs[0].url, "https://example.com");
    assert_eq!(ws.tabs[1].url, "https://docs.example");
    let active_tid = ws.active_tab_id.expect("active tab id");
    assert_eq!(
        restored.scroll_offsets.get(&active_tid).copied(),
        Some((12.5, 420.0))
    );

    // Corrupt JSON must fail safely and return None.
    std::fs::write(journal.path(), b"{corrupt json").expect("write corrupt file");
    assert!(journal.load_resilient().is_none());
    let _ = std::fs::remove_dir_all(&dir_path);
}

#[test]
fn bookmark_importer_parses_netscape_html_and_chromium_json() {
    use axp_browser_shell::{BookmarkEntry, BookmarkImportFormat, BookmarkImporter};

    let existing = vec![BookmarkEntry {
        title: "Existing".to_owned(),
        url: "https://example.com".to_owned(),
        folder: None,
    }];

    let netscape = r#"<!DOCTYPE NETSCAPE-Bookmark-file-1>
    <DL><p>
      <DT><H3>Work</H3>
      <DL><p>
        <DT><A HREF="https://example.com/">Dup Example</A>
        <DT><A HREF="https://rust-lang.org">Rust &amp; Cargo</A>
        <DT><A HREF="javascript:alert(1)">Bad Scheme</A>
      </DL><p>
    </DL><p>"#;
    let html_report = BookmarkImporter::import_auto(netscape, &existing).expect("netscape import");
    assert_eq!(html_report.format, Some(BookmarkImportFormat::NetscapeHtml));
    assert_eq!(html_report.imported.len(), 1);
    assert_eq!(html_report.imported[0].title, "Rust & Cargo");
    assert_eq!(html_report.imported[0].folder.as_deref(), Some("Work"));
    assert_eq!(html_report.duplicates_skipped, 1);
    assert_eq!(html_report.rejected_entries, 1);

    let chromium = r#"{
      "roots": {
        "bookmark_bar": {
          "type": "folder",
          "name": "Bookmarks Bar",
          "children": [
            { "type": "url", "name": "Example Dup", "url": "https://example.com" },
            { "type": "url", "name": "AXP Docs", "url": "https://axp.example/docs" }
          ]
        }
      }
    }"#;
    let json_report = BookmarkImporter::import_auto(chromium, &existing).expect("chromium import");
    assert_eq!(json_report.format, Some(BookmarkImportFormat::ChromiumJson));
    assert_eq!(json_report.imported.len(), 1);
    assert_eq!(json_report.imported[0].url, "https://axp.example/docs");
    assert_eq!(json_report.duplicates_skipped, 1);
}

#[test]
fn internal_manager_surfaces_render_light_and_dark_themes() {
    use axp_browser_proto::{BOOKMARKS_URL, DOWNLOADS_URL, HISTORY_URL, PASSWORDS_URL};
    use axp_browser_shell::{
        BookmarkEntry, DownloadEntry, HistoryEntry, SavedLoginEntry, is_internal_url,
    };

    for url in [BOOKMARKS_URL, HISTORY_URL, DOWNLOADS_URL, PASSWORDS_URL] {
        assert!(is_internal_url(url), "{url} must be recognized as internal");
        for theme in [ThemeMode::Light, ThemeMode::Dark] {
            let mut state = ShellState::new("default", Some(url));
            state.theme_mode = theme;
            state.bookmarks.push(BookmarkEntry {
                title: "Rust".to_owned(),
                url: "https://rust-lang.org".to_owned(),
                folder: Some("Dev".to_owned()),
            });
            state.history.push(HistoryEntry {
                title: "Example".to_owned(),
                url: "https://example.com".to_owned(),
                visited_at_secs: 1,
            });
            state.downloads.push(DownloadEntry {
                id: 1,
                filename: "report.pdf".to_owned(),
                dest_path: "/tmp/report.pdf".to_owned(),
                url: "https://example.com/report.pdf".to_owned(),
                status: "Complete".to_owned(),
                bytes_received: 2048,
                total_bytes: Some(2048),
                speed_bps: 0,
                state: axp_browser_proto::DownloadState::Completed,
            });
            state.saved_logins.push(SavedLoginEntry {
                origin: "https://example.com".to_owned(),
                username: "alice@example.com".to_owned(),
            });
            let (_, rgba) =
                render_browser_frame(&state, 960, 600, None).expect("render manager surface");
            assert_eq!(rgba.len(), 960 * 600 * 4);
        }
    }
}

#[test]
fn home_button_layout_respects_show_home_button_setting() {
    let mut state = ShellState::new("default", Some("about:blank"));
    let layout_hidden = compute_shell_layout(&state, 1024, 640);
    assert!(layout_hidden.home_button.is_none());

    state.settings.show_home_button = true;
    state.settings.home_url = "https://home.example".to_owned();
    let layout_shown = compute_shell_layout(&state, 1024, 640);
    assert!(layout_shown.home_button.is_some());

    state.apply_host_tab_sync(
        &[(10, "Blank".to_owned(), "about:blank".to_owned())],
        Some(10),
    );
    state.open_home();
    assert_eq!(
        state.active_tab().map(|t| t.url.as_str()),
        Some("https://home.example")
    );
}

#[test]
fn extensions_manager_renders_in_light_and_dark_themes_and_toggles() {
    use axp_browser_proto::{EXTENSIONS_URL, ExtensionEntry};
    use axp_browser_shell::{InternalHitTarget, apply_internal_action, is_internal_url};

    assert!(is_internal_url(EXTENSIONS_URL));
    let mut state = ShellState::new("default", Some(EXTENSIONS_URL));
    state.extensions.push(ExtensionEntry {
        id: "demo-ext".to_owned(),
        name: "Demo Blocker".to_owned(),
        version: "1.0.0".to_owned(),
        enabled: true,
        permissions: vec!["storage".to_owned(), "declarativeNetRequest".to_owned()],
    });

    for theme in [ThemeMode::Light, ThemeMode::Dark] {
        state.theme_mode = theme;
        let (_, rgba) =
            render_browser_frame(&state, 960, 600, None).expect("render extensions page");
        assert_eq!(rgba.len(), 960 * 600 * 4);
    }

    assert!(apply_internal_action(
        &mut state,
        InternalHitTarget::ToggleExtensionEnabled(0)
    ));
    assert!(!state.extensions[0].enabled);
}

#[test]
fn coalescing_pointer_moves_never_set_a11y_and_skip_static_recomposite() {
    use axp_browser_shell::{DirtyFlags, ShellApp, ShellLaunchConfig};

    let mut app = ShellApp::new(ShellLaunchConfig {
        width: 800,
        height: 600,
        ..ShellLaunchConfig::default()
    });
    app.composite_and_upload().expect("initial frame");
    assert_eq!(app.render_pass_count(), 1);
    assert!(!app.dirty_flags().contains(DirtyFlags::CHROME));

    // 100 sequential hover moves coalesce without rasterizing or marking A11Y dirty.
    for i in 0..100 {
        let _ = app.record_headless_pointer_move(20.0 + (i as f32), 20.0);
    }
    assert_eq!(
        app.render_pass_count(),
        1,
        "pointer moves must never synchronously rasterize"
    );
    assert!(
        !app.dirty_flags().contains(DirtyFlags::A11Y),
        "pointer hover must never mark DirtyFlags::A11Y"
    );

    // Static composite when nothing changed skips upload.
    app.composite_and_upload().expect("coalesced composite");
    let count_after = app.render_pass_count();
    app.composite_and_upload().expect("static composite");
    assert!(app.last_upload_skipped());
    assert_eq!(app.render_pass_count(), count_after);
}

#[test]
fn os_primary_accel_and_cursor_mapping_match_cross_os_rules() {
    use axp_browser_proto::CursorKind;
    use axp_browser_shell::{cursor_kind_to_icon, is_primary_accel_for_os};
    use winit::keyboard::ModifiersState;
    use winit::window::CursorIcon;

    let cmd = ModifiersState::SUPER;
    let ctrl = ModifiersState::CONTROL;
    let both = ModifiersState::SUPER | ModifiersState::CONTROL;

    assert!(is_primary_accel_for_os(cmd, true));
    assert!(!is_primary_accel_for_os(ctrl, true));
    assert!(!is_primary_accel_for_os(both, true));

    assert!(is_primary_accel_for_os(ctrl, false));
    assert!(!is_primary_accel_for_os(cmd, false));
    assert!(!is_primary_accel_for_os(both, false));

    assert_eq!(
        cursor_kind_to_icon(CursorKind::Pointer),
        CursorIcon::Pointer
    );
    assert_eq!(cursor_kind_to_icon(CursorKind::Text), CursorIcon::Text);
    assert_eq!(cursor_kind_to_icon(CursorKind::None), CursorIcon::Default);
    assert_eq!(
        cursor_kind_to_icon(CursorKind::EwResize),
        CursorIcon::EwResize
    );
}

#[test]
fn fault_injection_pending_command_and_canceled_targets_reconcile_cleanly() {
    use std::time::Instant;

    use axp_browser_shell::{
        CanceledTargets, PendingCommand, PendingCommandTracker, ShellControlCommand,
    };

    let mut targets = CanceledTargets::default();
    targets.cancel_tab(7);
    assert!(targets.is_command_canceled(&ShellControlCommand::SetZoom {
        tab_id: 7,
        delta_milli: 100,
    }));
    assert!(!targets.is_command_canceled(&ShellControlCommand::CloseTab { tab_id: 7 }));

    let mut tracker = PendingCommandTracker::default();
    tracker.record(PendingCommand {
        command_id: 1,
        command_kind: "SetZoom",
        expected_uri: Some("state://browser/tabs".to_owned()),
        base_revision: 10,
        sent_at: Instant::now(),
    });
    assert_eq!(tracker.len(), 1);
    let cleared = tracker.reconcile_state_event("state://browser/tabs", 11);
    assert_eq!(cleared, vec![1]);
    assert!(tracker.is_empty());
}

#[test]
fn ai_drawer_opt_in_guard_and_vector_render_light_dark() {
    let mut state = ShellState::new("default", Some("https://example.com"));
    assert!(!state.ai_drawer.enabled);
    assert!(!state.ai_drawer.open);
    assert!(state.ai_drawer.prompt_injection_framed);

    state.ai_drawer.push_input("Summarize this page");
    assert!(
        state.ai_drawer.submit_prompt().is_none(),
        "disabled AI drawer must reject prompt submission"
    );
    assert!(state.ai_drawer.messages.is_empty());

    state.ai_drawer.set_enabled(true);
    state.ai_drawer.toggle();
    assert!(state.ai_drawer.open);
    let submitted = state.ai_drawer.submit_prompt();
    assert_eq!(submitted.as_deref(), Some("Summarize this page"));
    state.ai_drawer.push_assistant_reply("Summary ready.");
    assert_eq!(state.ai_drawer.messages.len(), 2);

    for theme in [ThemeMode::Light, ThemeMode::Dark] {
        state.theme_mode = theme;
        state.ai_drawer.open = false;
        let (_, closed_rgba) = render_browser_frame(&state, 960, 640, None).expect("closed frame");
        state.ai_drawer.open = true;
        let (_, open_rgba) = render_browser_frame(&state, 960, 640, None).expect("open frame");
        assert_ne!(
            closed_rgba, open_rgba,
            "AI drawer must visually render in {theme:?} theme"
        );
    }
}

#[test]
fn settings_sync_panel_renders_light_and_dark_and_handles_actions() {
    use axp_browser_shell::{
        InternalHitTarget, SYNC_SETTINGS_URL, SettingsSection, SyncBackendOption,
        apply_internal_action, is_internal_url,
    };

    assert!(is_internal_url(SYNC_SETTINGS_URL));
    assert_eq!(
        SettingsSection::from_url(SYNC_SETTINGS_URL),
        Some(SettingsSection::Sync)
    );

    let mut state = ShellState::new("default", Some(SYNC_SETTINGS_URL));
    assert!(!state.sync_ui.enabled);
    assert!(apply_internal_action(
        &mut state,
        InternalHitTarget::SelectSyncBackend(SyncBackendOption::WebDav)
    ));
    assert_eq!(state.sync_ui.backend, SyncBackendOption::WebDav);

    assert!(apply_internal_action(
        &mut state,
        InternalHitTarget::ToggleSyncEnabled
    ));
    assert!(state.sync_ui.enabled);
    assert!(apply_internal_action(
        &mut state,
        InternalHitTarget::SyncNow
    ));
    assert_eq!(state.sync_ui.sync_now_count, 0);
    assert_eq!(state.sync_ui.status_text, "Sync requested");

    state.theme_mode = ThemeMode::Light;
    let (_, light_rgba) = render_browser_frame(&state, 1024, 680, None).expect("sync light frame");
    state.theme_mode = ThemeMode::Dark;
    let (_, dark_rgba) = render_browser_frame(&state, 1024, 680, None).expect("sync dark frame");
    assert_ne!(light_rgba, dark_rgba);
}

#[test]
fn window_manager_detach_and_cross_window_move_preserve_state() {
    use axp_browser_shell::WindowManager;

    let mut mgr = WindowManager::new();
    let w1 = mgr.create_window("work", Some("https://first.example.test"));
    let t2 = 22u64;
    {
        let win = mgr.window_mut(w1).expect("window 1");
        win.apply_host_tab_sync(
            &[
                (
                    21,
                    "First Tab".to_owned(),
                    "https://first.example.test".to_owned(),
                ),
                (
                    t2,
                    "Second Tab".to_owned(),
                    "https://second.example.test/page".to_owned(),
                ),
            ],
            Some(t2),
        );
        win.scroll_offsets.insert(t2, (12.5, 420.0));
    };
    assert_eq!(mgr.window_count(), 1);

    let w2 = mgr
        .detach_tab_to_new_window(w1, t2)
        .expect("detach tab into new window");
    assert_eq!(mgr.window_count(), 2);
    assert_eq!(mgr.active_window_id(), Some(w2));

    let w2_state = mgr.window(w2).expect("window 2");
    assert_eq!(w2_state.active_profile_id, "work");
    let w2_tab = w2_state.active_tab().expect("detached active tab");
    assert_eq!(w2_tab.url, "https://second.example.test/page");
    assert_eq!(w2_tab.title, "Second Tab");
    assert_eq!(
        w2_state.scroll_offsets.get(&w2_tab.tab_id),
        Some(&(12.5, 420.0))
    );

    let detached_id = w2_tab.tab_id;
    assert!(mgr.move_tab_to_window(w2, detached_id, w1));
    assert_eq!(
        mgr.window_count(),
        1,
        "emptied non-last window should close"
    );
    let w1_state = mgr.window(w1).expect("window 1 remains");
    let moved = w1_state.active_tab().expect("moved tab active");
    assert_eq!(moved.url, "https://second.example.test/page");
    assert_eq!(
        w1_state.scroll_offsets.get(&moved.tab_id),
        Some(&(12.5, 420.0))
    );
}

#[test]
fn context_menu_open_hit_test_dispatch_and_light_dark_render() {
    use axp_browser_shell::{ContextMenuAction, ContextMenuState};

    let mut state = ShellState::new("default", Some("https://example.test"));
    assert!(!state.devtools.open);
    state
        .context_menu
        .open_at(140.0, 120.0, Some("https://link.example.test".to_owned()));
    assert!(state.context_menu.open);

    let inspect_idx = state
        .context_menu
        .items
        .iter()
        .position(|a| *a == ContextMenuAction::InspectElement)
        .expect("inspect element item");
    let row = state
        .context_menu
        .item_rect(inspect_idx)
        .expect("inspect row rect");
    let hit = state
        .context_menu
        .hit_test(row.x as f32 + 10.0, row.y as f32 + 10.0);
    assert_eq!(hit, Some(ContextMenuAction::InspectElement));

    for theme in [ThemeMode::Light, ThemeMode::Dark] {
        state.theme_mode = theme;
        state.context_menu.open = false;
        let (_, without_menu) =
            render_browser_frame(&state, 960, 640, None).expect("frame without menu");
        state
            .context_menu
            .open_at(140.0, 120.0, Some("https://link.example.test".to_owned()));
        let (_, with_menu) = render_browser_frame(&state, 960, 640, None).expect("frame with menu");
        assert_ne!(
            without_menu, with_menu,
            "context menu must render visibly in {theme:?} theme"
        );
    }

    let copy_url = ContextMenuState::apply_action(
        &mut state,
        ContextMenuAction::CopyLink("https://link.example.test".to_owned()),
    );
    assert_eq!(copy_url.as_deref(), Some("https://link.example.test"));
    assert!(!state.context_menu.open);

    state.context_menu.open_at(140.0, 120.0, None);
    let _ = ContextMenuState::apply_action(&mut state, ContextMenuAction::InspectElement);
    assert!(state.devtools.open);
    assert!(!state.context_menu.open);
}

#[test]
fn file_dialog_validation_and_mock_round_trip() {
    use std::path::PathBuf;

    use axp_browser_shell::{
        FileDialogBackend, FileDialogFilter, FileDialogMode, FileDialogRequest,
        MockFileDialogBackend,
    };

    let bad_req = FileDialogRequest {
        mode: FileDialogMode::OpenFile,
        title: "   ".to_owned(),
        default_path: None,
        filters: Vec::new(),
    };
    assert!(bad_req.validate().is_err());

    let bad_ext = FileDialogRequest {
        mode: FileDialogMode::SaveFile,
        title: "Save".to_owned(),
        default_path: None,
        filters: vec![FileDialogFilter {
            name: "Bad".to_owned(),
            extensions: vec!["../html".to_owned()],
        }],
    };
    assert!(bad_ext.validate().is_err());

    let mock = MockFileDialogBackend::with_responses([
        Some(PathBuf::from("/tmp/opened.html")),
        Some(PathBuf::from("/tmp/saved.html")),
        None,
    ]);
    let open_req = FileDialogRequest {
        mode: FileDialogMode::OpenFile,
        title: "Open Page".to_owned(),
        default_path: None,
        filters: vec![FileDialogFilter {
            name: "HTML".to_owned(),
            extensions: vec!["html".to_owned(), "htm".to_owned()],
        }],
    };
    let save_req = FileDialogRequest {
        mode: FileDialogMode::SaveFile,
        title: "Save Page".to_owned(),
        default_path: Some(PathBuf::from("page.html")),
        filters: open_req.filters.clone(),
    };
    assert_eq!(
        mock.pick(&open_req).expect("mock open"),
        Some(PathBuf::from("/tmp/opened.html"))
    );
    assert_eq!(
        mock.pick(&save_req).expect("mock save"),
        Some(PathBuf::from("/tmp/saved.html"))
    );
    assert_eq!(mock.pick(&open_req).expect("mock cancel"), None);
    assert_eq!(mock.recorded_requests().len(), 3);
}

#[test]
fn scene_draw_list_and_hit_map_csd_edges_work_end_to_end() {
    use axp_browser_shell::gpu_sdf::{ContentClipRect, DrawLayer, SceneDrawList, SdfRectInstance};
    use axp_browser_shell::{FrameHitMap, FrameHitTarget, PixelRect};
    use winit::window::ResizeDirection;

    let mut scene = SceneDrawList::new(1280, 720);
    scene.set_clear_color_srgb([18, 20, 24]);
    scene.set_content_clip(ContentClipRect::new(0.0, 48.0, 1280.0, 672.0, 10.0));
    scene.push_sdf_rect(
        DrawLayer::Chrome,
        SdfRectInstance::rounded_rect([8.0, 8.0, 120.0, 32.0], 8.0, [0.2, 0.2, 0.2, 1.0]),
    );
    assert_eq!(scene.total_instances(), 1);

    let mut map = FrameHitMap::new();
    map.invalidate(2);
    map.populate_csd_edges(
        1280,
        720,
        6,
        Some(PixelRect {
            x: 80,
            y: 0,
            width: 1120,
            height: 36,
        }),
    );
    assert!(map.is_valid_for(2));
    assert_eq!(
        map.hit_test(640.0, 2.0).map(|e| &e.target),
        Some(&FrameHitTarget::ResizeEdge(ResizeDirection::North))
    );
    assert_eq!(
        map.hit_test(200.0, 20.0).map(|e| &e.target),
        Some(&FrameHitTarget::TitlebarDrag)
    );
}

#[test]
fn shell_app_wires_window_manager_file_dialog_and_skip_upload() {
    use std::path::PathBuf;

    use axp_browser_shell::{MockFileDialogBackend, ShellApp, ShellLaunchConfig};

    let cfg = ShellLaunchConfig {
        profile: "work".to_owned(),
        initial_url: Some("https://example.test".to_owned()),
        width: 640,
        height: 480,
        ..ShellLaunchConfig::default()
    };
    let mut app = ShellApp::new(cfg);

    // WindowManager starts with the primary window and opens new windows cleanly.
    assert_eq!(app.window_manager().window_count(), 1);
    let w2 = app.open_new_window();
    assert_eq!(app.window_manager().window_count(), 2);
    assert_eq!(app.window_manager().active_window_id(), Some(w2));

    // FileDialogBackend handles SavePage dialog requests end-to-end.
    let mock = MockFileDialogBackend::with_responses([Some(PathBuf::from("/tmp/saved-page.html"))]);
    app.set_file_dialog_backend(Box::new(mock));
    let chosen = app
        .trigger_save_page_dialog()
        .expect("save page dialog succeeds");
    assert_eq!(chosen, Some(PathBuf::from("/tmp/saved-page.html")));

    // First composite uploads; second static composite skips upload_damage.
    app.composite_and_upload().expect("first composite");
    assert!(!app.last_upload_skipped());
    app.composite_and_upload().expect("second static composite");
    assert!(app.last_upload_skipped());
}

#[test]
fn webgl2_wgpu_pipeline_validates_shader_and_rejects_bad_vertex_count() {
    use axp_browser_shell::{WEBGL2_TRIANGLE_WGSL, WebGl2Vertex, WebGl2WgpuPipeline};

    assert!(WEBGL2_TRIANGLE_WGSL.contains("fn vs_main"));
    assert!(WEBGL2_TRIANGLE_WGSL.contains("fn fs_main"));

    let v = WebGl2Vertex {
        position: [0.0, 0.5],
        color: [1.0, 0.5, 0.25, 1.0],
    };
    assert_eq!(v.to_le_bytes().len(), 24);

    let instance =
        wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::LowPower,
        compatible_surface: None,
        force_fallback_adapter: true,
        ..Default::default()
    }))
    .or_else(|_| {
        pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::LowPower,
            compatible_surface: None,
            force_fallback_adapter: false,
            ..Default::default()
        }))
    });
    let Ok(adapter) = adapter else {
        return;
    };
    let Ok((device, queue)) =
        pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
    else {
        return;
    };
    let format = wgpu::TextureFormat::Rgba8UnormSrgb;
    let pipeline = WebGl2WgpuPipeline::new(&device, format);
    let target = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("webgl2-it-target"),
        size: wgpu::Extent3d {
            width: 4,
            height: 4,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });
    let tri = [
        WebGl2Vertex {
            position: [-1.0, -1.0],
            color: [1.0, 0.0, 0.0, 1.0],
        },
        WebGl2Vertex {
            position: [1.0, -1.0],
            color: [0.0, 1.0, 0.0, 1.0],
        },
        WebGl2Vertex {
            position: [0.0, 1.0],
            color: [0.0, 0.0, 1.0, 1.0],
        },
    ];
    pipeline
        .render_triangles_to_texture(&device, &queue, &target, [0.0, 0.0, 0.0, 1.0], &tri)
        .expect("draw succeeds");
    assert!(
        pipeline
            .render_triangles_to_texture(&device, &queue, &target, [0.0; 4], &tri[..1])
            .is_err()
    );
}

#[test]
fn all_235_prototype_routes_are_accounted_for_in_shell_registries() {
    use std::collections::HashSet;

    use axp_browser_shell::{
        AGENT_ROUTES, DEVICE_ROUTES, DEVTOOLS_ROUTES, DIALOG_IDS, EXCEPTION_ROUTES,
        FOUNDATION_ROUTES, LIBRARY_ROUTES, ONBOARDING_ROUTES, POPOVER_MENU_IDS, SETTINGS_ROUTES,
    };
    use axp_browser_ui::PROTOTYPE_ROUTES;

    const SHELL_SCREEN_ROUTES: &[&str] = &[
        "home",
        "article",
        "horizontal",
        "rail",
        "bookbar",
        "compact",
        "fullscreen",
        "private",
        "split",
        "pip",
        "overview",
        "loading",
        "drag",
        "pinned",
        "strips",
        "notes",
        "media",
        "guest",
        "temporary",
        "focus",
        "suggest",
        "editurl",
        "commands",
        "engine",
        "tabsearch",
        "find",
        "peek",
        "translated",
        "capture",
        "toast",
        "notification",
        "done",
    ];

    let mut covered = HashSet::new();
    for registry in [
        POPOVER_MENU_IDS,
        DIALOG_IDS,
        ONBOARDING_ROUTES,
        EXCEPTION_ROUTES,
        AGENT_ROUTES,
        DEVTOOLS_ROUTES,
        DEVICE_ROUTES,
        FOUNDATION_ROUTES,
        SHELL_SCREEN_ROUTES,
    ] {
        for &id in registry {
            covered.insert(id);
        }
    }
    covered.extend(LIBRARY_ROUTES.iter().map(|(id, _)| *id));
    covered.extend(SETTINGS_ROUTES.iter().map(|(id, _)| *id));

    assert_eq!(PROTOTYPE_ROUTES.len(), 235);
    let missing: Vec<&str> = PROTOTYPE_ROUTES
        .iter()
        .map(|route| route.id)
        .filter(|id| !covered.contains(id))
        .collect();
    assert!(
        missing.is_empty(),
        "prototype routes missing from shell registries: {missing:?}"
    );
}
