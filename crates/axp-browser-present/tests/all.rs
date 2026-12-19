//! Consolidated integration tests for `axp-browser-present`.

use axp_browser_present::{
    CaptureBarrier, CapturePhase, DEFAULT_VIEWPORT_HEIGHT, DEFAULT_VIEWPORT_WIDTH, DamageRect,
    HitTestResult, LatestFrameQueue, MAX_CANVAS_BYTES, MAX_CANVAS_DIM, MAX_IN_FLIGHT_FRAMES,
    PendingFrame, PresentError, PresentationMode, SensitiveReason, SensitiveRect,
    StackingContextItem, StackingLayer, ViewportTransform, classify_sensitive_field,
    hit_test_point, mask_rgba_for_agent, mask_semantic_value, validate_canvas_budget,
};

fn rect(x: u32, y: u32, width: u32, height: u32) -> DamageRect {
    DamageRect {
        x,
        y,
        width,
        height,
    }
}

fn item(
    frame_id: u64,
    node_slot: u32,
    layer: StackingLayer,
    z_index: i32,
    paint_order: u32,
    bounds: DamageRect,
) -> StackingContextItem {
    StackingContextItem {
        frame_id,
        node_slot,
        layer,
        z_index,
        paint_order,
        bounds,
        clip_rect: None,
        pointer_events_none: false,
        inert_or_disabled: false,
        closed_shadow_host: None,
        remote_child_frame: None,
    }
}

#[test]
fn queue_backpressure_smoke() -> Result<(), PresentError> {
    assert_eq!(DEFAULT_VIEWPORT_WIDTH, 1280);
    assert_eq!(DEFAULT_VIEWPORT_HEIGHT, 720);
    assert_ne!(PresentationMode::Unwatched, PresentationMode::HumanControl);

    let mut queue = LatestFrameQueue::default();
    for id in 1..=3 {
        let frame = PendingFrame {
            frame_id: id,
            viewport_revision: 1,
            damage: rect(0, 0, 100, 100),
        };
        let sent = queue.push(frame);
        if id <= MAX_IN_FLIGHT_FRAMES as u64 {
            assert_eq!(sent, Some(frame));
        } else {
            assert_eq!(sent, None);
        }
    }
    let released = queue.ack()?;
    assert!(released.is_some());
    Ok(())
}

#[test]
fn b07_top_layer_beats_high_z_index_and_blocks_oopif() {
    let mut oopif = item(1, 2, StackingLayer::Normal, 50, 1, rect(10, 10, 200, 200));
    oopif.remote_child_frame = Some(99);

    let high_z_normal = item(1, 3, StackingLayer::Normal, 9999, 2, rect(10, 10, 200, 200));
    let top_layer_backdrop = item(1, 4, StackingLayer::TopLayer, 0, 0, rect(0, 0, 400, 400));

    // Top layer strictly beats high z-index normal content and OOPIF placeholders.
    assert_eq!(
        hit_test_point(&[oopif, high_z_normal, top_layer_backdrop], 50, 60),
        HitTestResult::Hit {
            frame_id: 1,
            node_slot: 4,
            retargeted_from_closed_shadow: false,
        }
    );

    // Without top layer or occluding sibling, hit routes to remote child frame with local coords.
    assert_eq!(
        hit_test_point(&[oopif], 50, 60),
        HitTestResult::RemoteFrame {
            parent_frame_id: 1,
            child_frame_id: 99,
            local_x: 40,
            local_y: 50,
        }
    );
}

#[test]
fn b07_respects_clip_rect_pointer_events_none_and_inert_blocking() {
    let underneath = item(1, 1, StackingLayer::Normal, 1, 1, rect(0, 0, 100, 100));

    let mut clipped = item(1, 2, StackingLayer::Normal, 10, 2, rect(0, 0, 100, 100));
    clipped.clip_rect = Some(rect(0, 0, 20, 20));
    assert_eq!(
        hit_test_point(&[underneath, clipped], 50, 50),
        HitTestResult::Hit {
            frame_id: 1,
            node_slot: 1,
            retargeted_from_closed_shadow: false,
        }
    );

    let mut passthrough = item(1, 3, StackingLayer::TopLayer, 10, 3, rect(0, 0, 100, 100));
    passthrough.pointer_events_none = true;
    assert_eq!(
        hit_test_point(&[underneath, passthrough], 50, 50),
        HitTestResult::Hit {
            frame_id: 1,
            node_slot: 1,
            retargeted_from_closed_shadow: false,
        }
    );

    let mut inert_modal = item(1, 4, StackingLayer::TopLayer, 0, 4, rect(0, 0, 100, 100));
    inert_modal.inert_or_disabled = true;
    assert_eq!(
        hit_test_point(&[underneath, inert_modal], 50, 50),
        HitTestResult::BlockedByInert {
            frame_id: 1,
            node_slot: 4,
        }
    );
    assert_eq!(hit_test_point(&[underneath], 150, 150), HitTestResult::Miss);
}

#[test]
fn b04_closed_shadow_retargets_to_host_slot() {
    let mut inner = item(7, 42, StackingLayer::Normal, 5, 1, rect(10, 10, 50, 30));
    inner.closed_shadow_host = Some(10);

    assert_eq!(
        hit_test_point(&[inner], 20, 20),
        HitTestResult::Hit {
            frame_id: 7,
            node_slot: 10,
            retargeted_from_closed_shadow: true,
        }
    );

    // An OOPIF inside a closed shadow root retargets to the host instead of leaking frame routing.
    let mut shadow_oopif = inner;
    shadow_oopif.remote_child_frame = Some(88);
    assert_eq!(
        hit_test_point(&[shadow_oopif], 20, 20),
        HitTestResult::Hit {
            frame_id: 7,
            node_slot: 10,
            retargeted_from_closed_shadow: true,
        }
    );
}

#[test]
fn split_masking_classifies_and_redacts_agent_copy_only() -> Result<(), PresentError> {
    assert_eq!(
        classify_sensitive_field(Some("password"), None, None, false),
        Some(SensitiveReason::PasswordInput)
    );
    assert_eq!(
        classify_sensitive_field(Some("text"), Some("section-1 cc-number"), None, false),
        Some(SensitiveReason::AutocompleteSecret)
    );
    assert_eq!(
        classify_sensitive_field(None, Some("one-time-code"), None, false),
        Some(SensitiveReason::AutocompleteSecret)
    );
    assert_eq!(
        classify_sensitive_field(None, None, Some("disc"), false),
        Some(SensitiveReason::WebkitTextSecurity)
    );
    assert_eq!(
        classify_sensitive_field(None, None, None, true),
        Some(SensitiveReason::HostPolicyRule)
    );
    assert_eq!(
        classify_sensitive_field(Some("text"), Some("email"), Some("none"), false),
        None
    );

    assert_eq!(
        mask_semantic_value("hunter2", Some(SensitiveReason::PasswordInput)),
        "[REDACTED]"
    );
    assert_eq!(mask_semantic_value("public", None), "public");

    let human_surface = vec![0xAAu8; 4 * 4 * 4];
    let mut agent_capture = human_surface.clone();
    let masked = mask_rgba_for_agent(
        4,
        4,
        &mut agent_capture,
        &[SensitiveRect {
            rect: rect(1, 1, 2, 2),
            reason: SensitiveReason::PasswordInput,
        }],
    )?;
    assert_eq!(masked, 1);

    // Pixel (0, 0) stays untouched; pixel (1, 1) is redacted; human surface stays unmasked.
    assert_eq!(&agent_capture[0..4], &[0xAA, 0xAA, 0xAA, 0xAA]);
    let redacted_offset = (4 + 1) * 4;
    assert_eq!(
        &agent_capture[redacted_offset..redacted_offset + 4],
        &[0x18, 0x18, 0x18, 0xFF]
    );
    assert_eq!(
        &human_surface[redacted_offset..redacted_offset + 4],
        &[0xAA; 4]
    );

    let err = mask_rgba_for_agent(4, 4, &mut [0u8; 10], &[]);
    assert!(matches!(err, Err(PresentError::InvalidBufferSize { .. })));

    // Out-of-bounds and x = u32::MAX overflow rects are skipped; partial overlap clamps cleanly.
    let mut clamp_buf = vec![0xBBu8; 4 * 4 * 4];
    let clamp_masked = mask_rgba_for_agent(
        4,
        4,
        &mut clamp_buf,
        &[
            SensitiveRect {
                rect: rect(10, 10, 5, 5),
                reason: SensitiveReason::HostPolicyRule,
            },
            SensitiveRect {
                rect: rect(u32::MAX, 0, 10, 10),
                reason: SensitiveReason::HostPolicyRule,
            },
            SensitiveRect {
                rect: rect(3, 3, 10, 10),
                reason: SensitiveReason::PasswordInput,
            },
        ],
    )?;
    assert_eq!(clamp_masked, 1);
    let corner_offset = (3 * 4 + 3) * 4;
    assert_eq!(
        &clamp_buf[corner_offset..corner_offset + 4],
        &[0x18, 0x18, 0x18, 0xFF]
    );
    assert_eq!(&clamp_buf[0..4], &[0xBB; 4]);
    Ok(())
}

#[test]
fn b08_canvas_budget_dpr_transform_and_three_phase_barrier() -> Result<(), PresentError> {
    assert_eq!(MAX_CANVAS_DIM, 4_096);
    assert_eq!(MAX_CANVAS_BYTES, 64 * 1024 * 1024);
    assert_eq!(validate_canvas_budget(1280, 720)?, 1280 * 720 * 4);
    assert_eq!(validate_canvas_budget(4096, 4096)?, MAX_CANVAS_BYTES);
    assert!(matches!(
        validate_canvas_budget(0, 100),
        Err(PresentError::CanvasBudgetExceeded { .. })
    ));
    assert!(matches!(
        validate_canvas_budget(4097, 100),
        Err(PresentError::CanvasBudgetExceeded { .. })
    ));

    let vp = ViewportTransform::new(3, 2.0, 10.0, 25.0, 1280, 720)?;
    let phys = vp.css_to_physical(50.0, 45.0);
    assert_eq!(phys, (80.0, 40.0));
    assert_eq!(vp.physical_to_css(phys.0, phys.1), (50.0, 45.0));

    assert!(matches!(
        ViewportTransform::new(3, 0.0, 0.0, 0.0, 1280, 720),
        Err(PresentError::InvalidTransform(_))
    ));
    assert!(matches!(
        ViewportTransform::new(3, f32::NAN, 0.0, 0.0, 1280, 720),
        Err(PresentError::InvalidTransform(_))
    ));
    assert!(matches!(
        ViewportTransform::new(3, 1.0, f32::INFINITY, 0.0, 1280, 720),
        Err(PresentError::InvalidTransform(_))
    ));

    let mut barrier = CaptureBarrier::new(3);
    assert_eq!(barrier.phase(), CapturePhase::HostRequest);
    assert!(matches!(
        barrier.display_lists_ready(3),
        Err(PresentError::InvalidCapturePhase { .. })
    ));

    barrier.begin_display_lists()?;
    assert_eq!(barrier.phase(), CapturePhase::WaitingOnPipelineDisplayLists);
    assert_eq!(
        barrier.display_lists_ready(2),
        Err(PresentError::StaleViewportRevision {
            expected: 3,
            actual: 2,
        })
    );

    barrier.display_lists_ready(3)?;
    assert_eq!(barrier.phase(), CapturePhase::WaitingOnFrame);
    assert_eq!(
        barrier.frame_ready(4),
        Err(PresentError::StaleViewportRevision {
            expected: 3,
            actual: 4,
        })
    );

    barrier.frame_ready(3)?;
    assert!(barrier.is_ready());
    Ok(())
}
