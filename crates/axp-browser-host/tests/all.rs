//! Consolidated integration tests for `axp-browser-host`.

use axp_browser_host::{
    ActRequest, ControlArbiter, DEFAULT_TAKEOVER_DRAIN_MS, EngineAdapter, FrameEntry, FrameTree,
    HostError, InProcessTestAdapter, NO_PARENT, NodeValidityTable, ObserveConsistency, RectF32,
    SocketPairAdapter, ValidityEntry, host_protocol_version, serve_renderer_loop,
};
use axp_browser_ipc::{
    FramedTransport, WireActionOp, WireNodeEntry, WireObservation, WireProjectionPatch,
};
use axp_browser_present::PresentationMode;
use axp_browser_proto::ControlOwner;

#[test]
fn host_control_and_frame_tree_smoke() -> Result<(), HostError> {
    assert_eq!(host_protocol_version(), "1.0.0");
    assert_eq!(DEFAULT_TAKEOVER_DRAIN_MS, 50);
    assert_eq!(std::mem::size_of::<ValidityEntry>(), 12);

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

#[tokio::test]
async fn socketpair_observe_cached_vs_consistent_catches_mutation() -> Result<(), HostError> {
    let (host_tx, mut renderer_tx) = FramedTransport::pair().expect("socketpair");
    let renderer = InProcessTestAdapter::new();
    let renderer_ctrl = renderer.clone();

    let server = tokio::spawn(async move {
        renderer_tx
            .handshake_renderer("axpb-test")
            .await
            .expect("renderer handshake");
        serve_renderer_loop(renderer_tx, renderer).await
    });

    let host = SocketPairAdapter::connect(host_tx, "axpb-test").await?;
    let nav = host.open_url(1, "https://example.test").await?;
    assert_eq!(nav.document_epoch, 1);

    let first = host
        .observe_with_consistency(nav.frame_id, ObserveConsistency::Consistent, 64)
        .await?;
    let WireObservation::Patch(first_patch) = first else {
        panic!("expected initial snapshot patch");
    };
    assert_eq!(first_patch.nodes.len(), 1);
    assert_eq!(host.validity_len(nav.frame_id).await, 1);

    // Mutate renderer state without notifying host cache.
    renderer_ctrl.script_mutation(
        nav.frame_id,
        vec![WireNodeEntry {
            slot_index: 1,
            slot_generation: 1,
            parent_slot: 0,
            role: "button".to_string(),
            label: "Submit".to_string(),
            value: None,
            bounds: [10.0, 10.0, 80.0, 30.0],
        }],
        &[],
    )?;

    // Cached observe returns stale 1-node snapshot without hitting renderer watermark.
    let cached = host
        .observe_with_consistency(nav.frame_id, ObserveConsistency::Cached, 64)
        .await?;
    let WireObservation::Patch(cached_patch) = cached else {
        panic!("expected cached patch");
    };
    assert_eq!(cached_patch.nodes.len(), 1);

    // Consistent observe checks watermark, detects drift, and fetches 2-node snapshot.
    let consistent = host
        .observe_with_consistency(nav.frame_id, ObserveConsistency::Consistent, 64)
        .await?;
    let WireObservation::Patch(consistent_patch) = consistent else {
        panic!("expected refreshed patch");
    };
    assert_eq!(consistent_patch.nodes.len(), 2);
    assert_eq!(host.validity_len(nav.frame_id).await, 2);

    drop(host);
    server.await.expect("server join")?;
    Ok(())
}

#[test]
fn validity_table_rejects_cycles_regressed_generations_and_dangling_children() {
    let mut table = NodeValidityTable::new();
    let initial = WireProjectionPatch {
        frame_id: 1,
        origin_id: 10,
        document_epoch: 1,
        cursor: 1,
        mutation_seq: 1,
        is_snapshot: true,
        nodes: vec![
            WireNodeEntry {
                slot_index: 0,
                slot_generation: 2,
                parent_slot: NO_PARENT,
                role: "document".to_string(),
                label: "Root".to_string(),
                value: None,
                bounds: [0.0, 0.0, 100.0, 100.0],
            },
            WireNodeEntry {
                slot_index: 1,
                slot_generation: 2,
                parent_slot: 0,
                role: "group".to_string(),
                label: "Child".to_string(),
                value: None,
                bounds: [0.0, 0.0, 50.0, 50.0],
            },
        ],
        removed_slots: Vec::new(),
        geometry_scroll_deltas: Vec::new(),
    };
    table
        .apply_and_check_patch(1, 10, 1, &initial)
        .expect("initial snapshot valid");

    // Cyclic parent link (0 -> 1 -> 0).
    let cyclic = WireProjectionPatch {
        cursor: 2,
        mutation_seq: 2,
        is_snapshot: false,
        nodes: vec![WireNodeEntry {
            slot_index: 0,
            slot_generation: 2,
            parent_slot: 1,
            role: "document".to_string(),
            label: "Root".to_string(),
            value: None,
            bounds: [0.0, 0.0, 100.0, 100.0],
        }],
        ..initial.clone()
    };
    let err = table
        .apply_and_check_patch(1, 10, 1, &cyclic)
        .expect_err("cycle must fail");
    assert!(matches!(err, HostError::InvalidPatch(msg) if msg.contains("cyclic")));

    // Regressed slot_generation (2 -> 1).
    let regressed = WireProjectionPatch {
        cursor: 2,
        mutation_seq: 2,
        is_snapshot: false,
        nodes: vec![WireNodeEntry {
            slot_index: 1,
            slot_generation: 1,
            parent_slot: 0,
            role: "group".to_string(),
            label: "Child".to_string(),
            value: None,
            bounds: [0.0, 0.0, 50.0, 50.0],
        }],
        ..initial.clone()
    };
    let err = table
        .apply_and_check_patch(1, 10, 1, &regressed)
        .expect_err("regressed generation must fail");
    assert!(matches!(err, HostError::InvalidPatch(msg) if msg.contains("regressed")));

    // Removing parent 0 while child 1 survives leaves a dangling child.
    let dangling = WireProjectionPatch {
        cursor: 2,
        mutation_seq: 2,
        is_snapshot: false,
        nodes: Vec::new(),
        removed_slots: vec![0],
        ..initial
    };
    let err = table
        .apply_and_check_patch(1, 10, 1, &dangling)
        .expect_err("dangling child must fail");
    assert!(matches!(err, HostError::InvalidPatch(msg) if msg.contains("dangling")));

    // Failed patches must leave previously committed entries intact.
    assert_eq!(table.frame_len(1), 2);
    assert_eq!(table.frame_cursor(1), Some(1));
}

#[tokio::test]
async fn push_control_generation_blocks_stale_act_on_renderer() -> Result<(), HostError> {
    let (host_tx, mut renderer_tx) = FramedTransport::pair().expect("socketpair");
    let renderer = InProcessTestAdapter::new();
    let server = tokio::spawn(async move {
        renderer_tx
            .handshake_renderer("axpb-test")
            .await
            .expect("renderer handshake");
        serve_renderer_loop(renderer_tx, renderer).await
    });

    let host = SocketPairAdapter::connect(host_tx, "axpb-test").await?;
    let nav = host.open_url(1, "https://fence.test").await?;
    let ack = host.push_control_generation(2).await?;
    assert_eq!(ack, 2);

    // Stale action stamped with generation 1 is rejected by renderer fence.
    let stale_err = host
        .act(ActRequest {
            frame_id: nav.frame_id,
            origin_id: nav.origin_id,
            document_epoch: nav.document_epoch,
            control_generation: 1,
            slot_index: 0,
            slot_generation: 1,
            op: WireActionOp::Activate,
        })
        .await
        .expect_err("stale control_generation must fail");
    assert!(matches!(
        stale_err,
        HostError::RendererError { code: 1, .. }
    ));

    // Fresh action stamped with generation 2 succeeds.
    let outcome = host
        .act(ActRequest {
            frame_id: nav.frame_id,
            origin_id: nav.origin_id,
            document_epoch: nav.document_epoch,
            control_generation: 2,
            slot_index: 0,
            slot_generation: 1,
            op: WireActionOp::Activate,
        })
        .await?;
    assert!(outcome.applied);

    drop(host);
    server.await.expect("server join")?;
    Ok(())
}

#[tokio::test]
async fn ipc_drop_fails_in_flight_act_cleanly() -> Result<(), HostError> {
    let (host_tx, mut renderer_tx) = FramedTransport::pair().expect("socketpair");
    let dropper = tokio::spawn(async move {
        renderer_tx
            .handshake_renderer("axpb-test")
            .await
            .expect("renderer handshake");
        let _req = renderer_tx.recv_request().await.expect("recv act request");
        drop(renderer_tx);
    });

    let host = SocketPairAdapter::connect(host_tx, "axpb-test").await?;
    let err = host
        .act(ActRequest {
            frame_id: 1,
            origin_id: 1,
            document_epoch: 1,
            control_generation: 0,
            slot_index: 0,
            slot_generation: 1,
            op: WireActionOp::Focus,
        })
        .await
        .expect_err("dropped ipc must fail in-flight act");
    assert_eq!(err, HostError::TransportClosed);

    dropper.await.expect("dropper join");
    Ok(())
}
