//! Consolidated integration smoke tests for `axp-browser-host`.

use axp_browser_host::{
    ControlArbiter, DEFAULT_TAKEOVER_DRAIN_MS, FrameEntry, FrameTree, HostError, RectF32,
    host_protocol_version,
};
use axp_browser_present::PresentationMode;
use axp_browser_proto::ControlOwner;

#[test]
fn host_control_and_frame_tree_smoke() -> Result<(), HostError> {
    assert_eq!(host_protocol_version(), "1.0.0");
    assert_eq!(DEFAULT_TAKEOVER_DRAIN_MS, 50);

    let mut arbiter = ControlArbiter::default();
    let generation = arbiter.request_human_control();
    assert_eq!(generation, 1);
    assert_eq!(arbiter.owner(), ControlOwner::Human);
    assert_eq!(arbiter.mode(), PresentationMode::HumanControl);

    let mut tree = FrameTree::default();
    tree.upsert(
        1,
        FrameEntry {
            tab_id: 1,
            parent_frame_id: None,
            renderer_pid: 100,
            origin_id: 1,
            document_epoch: 1,
            surface_id: None,
            parent_clip_rect: RectF32 {
                x: 0.0,
                y: 0.0,
                width: 1280.0,
                height: 720.0,
            },
            transform_2d: [1.0, 0.0, 0.0, 1.0, 0.0, 0.0],
            z_order: 0,
            visible: true,
        },
    );
    assert_eq!(tree.bump_document_epoch(1)?, 2);
    Ok(())
}
