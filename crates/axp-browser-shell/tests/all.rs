//! Consolidated integration tests for `axp-browser-shell`.

use accesskit::Role;
use axp_browser_present::DamageRect;
use axp_browser_shell::{
    ChromeHitTarget, ControlPrivilege, MAX_CONTROL_FRAME_BYTES, PaneRect, ProfileMeta,
    ShellControlAuth, ShellControlCommand, ShellError, ShellState, SplitAxis, SplitNode, TabItem,
    Workspace, build_chrome_a11y_tree, decode_control_frame, encode_control_frame, hit_test_chrome,
    pack_damage_subrect, pane_node_id, render_browser_frame, tab_node_id,
};

#[test]
fn shell_workflow_state_a11y_and_control_end_to_end() {
    let mut state = ShellState::new("default", Some("https://example.com"));
    let second_tab = state.open_tab("Docs", "https://docs.example.com");
    let split_tab = state
        .split_active_tab(SplitAxis::Vertical, "https://api.example.com")
        .expect("split active tab");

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
        ProfileMeta {
            id: "work".to_owned(),
            display_name: "Work".to_owned(),
            accent_rgb: [10, 160, 120],
            is_ephemeral: false,
        },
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
    let tree = build_chrome_a11y_tree(&state, "AXP Browser — Work");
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

    let auth = ShellControlAuth::new(b"secret-session-token".to_vec()).expect("auth");
    let switch_cmd = ShellControlCommand::SwitchWorkspace {
        profile_id: "default".to_owned(),
        workspace_id: "main".to_owned(),
        tab_id: Some(second_tab),
    };
    let encoded = encode_control_frame(&switch_cmd).expect("encode");
    assert!(encoded.len() <= MAX_CONTROL_FRAME_BYTES + 4);
    let decoded = decode_control_frame(&encoded).expect("decode");
    assert_eq!(decoded, switch_cmd);
    assert!(matches!(
        auth.authorize(None, &decoded),
        Err(ShellError::PrivilegedActionDenied(_))
    ));
    assert_eq!(
        auth.authorize(Some(b"secret-session-token"), &decoded)
            .expect("privileged switch"),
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
    )
    .expect("pack")
    .expect("non-empty");
    assert_eq!(packed.bytes_per_row % 256, 0);
    assert_eq!(packed.rect.width, 3);
    assert_eq!(packed.rect.height, 2);
}

#[test]
fn chrome_render_and_tab_click_hit_testing() {
    let mut state = ShellState::new("default", Some("https://example.com"));
    let second_tab = state.open_tab("Docs", "https://docs.example.com");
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

    // Accent rail pixel matches active profile accent color.
    let rail_idx = (10 * 960 + 1) * 4;
    assert_eq!(&rgba[rail_idx..rail_idx + 4], &[32, 164, 240, 255]);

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
        hit_test_chrome(&layout, tab_rect.x as f32 + 4.0, tab_rect.y as f32 + 4.0),
        ChromeHitTarget::Tab(second_tab)
    );
}
