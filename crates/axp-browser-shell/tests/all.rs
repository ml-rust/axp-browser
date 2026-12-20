//! Consolidated integration tests for `axp-browser-shell`.

use accesskit::Role;
use axp_browser_present::DamageRect;
use axp_browser_shell::{
    ControlPrivilege, MAX_CONTROL_FRAME_BYTES, PaneRect, ProfileMeta, ShellControlAuth,
    ShellControlCommand, ShellError, ShellState, SplitAxis, SplitNode, TabItem, Workspace,
    build_chrome_a11y_tree, decode_control_frame, encode_control_frame, pack_damage_subrect,
    pane_node_id, tab_node_id,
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
