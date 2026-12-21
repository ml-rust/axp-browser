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

#[cfg(target_os = "linux")]
#[tokio::test]
async fn sideband_auth_memfd_frame_and_ack_round_trip() -> Result<(), PresentError> {
    use std::io::Read;

    use axp_browser_present::{
        SidebandClient, SidebandFrameMeta, SidebandServer, ViewerInputEvent,
    };
    use tokio::net::UnixStream;

    // 1. Invalid surface token must be rejected.
    let (server_sock, client_sock) =
        UnixStream::pair().map_err(|e| PresentError::Io(e.to_string()))?;
    let expected_uid = server_sock
        .peer_cred()
        .map_err(|e| PresentError::Io(e.to_string()))?
        .uid();

    let client_bad = tokio::spawn(async move {
        SidebandClient::connect_authenticated(client_sock, "wrong-token").await
    });
    let auth_err = SidebandServer::authenticate_viewer(server_sock, "good-token", expected_uid)
        .await
        .err()
        .expect("invalid token must fail");
    assert!(matches!(auth_err, PresentError::AuthFailed(_)));
    let _ = client_bad
        .await
        .map_err(|e| PresentError::Io(e.to_string()))??;

    // 2. Valid token + matching SO_PEERCRED succeeds and exchanges memfd frame + AckFrame.
    let (server_sock, client_sock) =
        UnixStream::pair().map_err(|e| PresentError::Io(e.to_string()))?;
    let expected_uid = server_sock
        .peer_cred()
        .map_err(|e| PresentError::Io(e.to_string()))?
        .uid();

    let rgba: Vec<u8> = (0..4 * 2 * 4).map(|i| (i * 7) as u8).collect();
    let expected_rgba = rgba.clone();
    let meta = SidebandFrameMeta {
        frame_id: 11,
        viewport_revision: 3,
        width: 4,
        height: 2,
        damage: rect(0, 0, 4, 2),
        byte_len: rgba.len() as u64,
        devtools: None,
    };

    let client_task = tokio::spawn(async move {
        let mut client = SidebandClient::connect_authenticated(client_sock, "good-token").await?;
        let (rx_meta, rx_fd) = client.recv_frame().await?;
        let mut file = std::fs::File::from(rx_fd);
        let mut rx_rgba = Vec::new();
        file.read_to_end(&mut rx_rgba)
            .map_err(|e| PresentError::Io(e.to_string()))?;
        client
            .send_input(&ViewerInputEvent::AckFrame {
                frame_id: rx_meta.frame_id,
            })
            .await?;
        Ok::<(SidebandFrameMeta, Vec<u8>), PresentError>((rx_meta, rx_rgba))
    });

    let mut server =
        SidebandServer::authenticate_viewer(server_sock, "good-token", expected_uid).await?;
    server.send_frame(&meta, &rgba).await?;
    let ack = server.recv_input().await?;
    assert_eq!(ack, ViewerInputEvent::AckFrame { frame_id: 11 });

    let (rx_meta, rx_rgba) = client_task
        .await
        .map_err(|e| PresentError::Io(e.to_string()))??;
    assert_eq!(rx_meta, meta);
    assert_eq!(rx_rgba, expected_rgba);
    Ok(())
}

#[cfg(target_os = "linux")]
fn read_sealed_memfd(fd: std::os::fd::OwnedFd) -> Result<Vec<u8>, PresentError> {
    use std::io::{Read, Write};

    let mut file = std::fs::File::from(fd);
    let mut buf = Vec::new();
    file.read_to_end(&mut buf)
        .map_err(|e| PresentError::Io(e.to_string()))?;
    assert!(
        file.write_all(&[0xFF]).is_err(),
        "memfd must be write-sealed"
    );
    Ok(buf)
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn sideband_coalesced_frames_uid_mismatch_and_write_seal() -> Result<(), PresentError> {
    use axp_browser_present::{
        SidebandClient, SidebandFrameMeta, SidebandServer, ViewerInputEvent,
    };
    use tokio::net::UnixStream;

    // 1. Empty expected token and mismatched SO_PEERCRED UID are rejected.
    let (server_sock, _client_sock) =
        UnixStream::pair().map_err(|e| PresentError::Io(e.to_string()))?;
    let real_uid = server_sock
        .peer_cred()
        .map_err(|e| PresentError::Io(e.to_string()))?
        .uid();
    let empty_err = SidebandServer::authenticate_viewer(server_sock, "", real_uid)
        .await
        .err()
        .expect("empty token must fail");
    assert!(matches!(empty_err, PresentError::AuthFailed(_)));

    let (server_sock, _client_sock) =
        UnixStream::pair().map_err(|e| PresentError::Io(e.to_string()))?;
    let wrong_uid = real_uid.wrapping_add(1);
    let uid_err = SidebandServer::authenticate_viewer(server_sock, "good-token", wrong_uid)
        .await
        .err()
        .expect("uid mismatch must fail");
    assert!(matches!(uid_err, PresentError::AuthFailed(_)));

    // 2. Two back-to-back send_frame calls (MAX_IN_FLIGHT_FRAMES = 2) before two recv_frame calls,
    //    and verifying the received memfd is write-sealed.
    let (server_sock, client_sock) =
        UnixStream::pair().map_err(|e| PresentError::Io(e.to_string()))?;
    let expected_uid = server_sock
        .peer_cred()
        .map_err(|e| PresentError::Io(e.to_string()))?
        .uid();

    let rgba1: Vec<u8> = (0..2 * 2 * 4).map(|i| (i * 3) as u8).collect();
    let rgba2: Vec<u8> = (0..2 * 2 * 4).map(|i| (i * 5 + 1) as u8).collect();
    let meta1 = SidebandFrameMeta {
        frame_id: 1,
        viewport_revision: 1,
        width: 2,
        height: 2,
        damage: rect(0, 0, 2, 2),
        byte_len: rgba1.len() as u64,
        devtools: None,
    };
    let meta2 = SidebandFrameMeta {
        frame_id: 2,
        viewport_revision: 1,
        width: 2,
        height: 2,
        damage: rect(0, 0, 2, 2),
        byte_len: rgba2.len() as u64,
        devtools: None,
    };

    let client_task = tokio::spawn(async move {
        let mut client = SidebandClient::connect_authenticated(client_sock, "good-token").await?;
        let (rx_meta1, rx_fd1) = client.recv_frame().await?;
        let (rx_meta2, rx_fd2) = client.recv_frame().await?;
        let buf1 = read_sealed_memfd(rx_fd1)?;
        let buf2 = read_sealed_memfd(rx_fd2)?;

        client
            .send_input(&ViewerInputEvent::AckFrame {
                frame_id: rx_meta1.frame_id,
            })
            .await?;
        client
            .send_input(&ViewerInputEvent::AckFrame {
                frame_id: rx_meta2.frame_id,
            })
            .await?;
        Ok::<((SidebandFrameMeta, Vec<u8>), (SidebandFrameMeta, Vec<u8>)), PresentError>((
            (rx_meta1, buf1),
            (rx_meta2, buf2),
        ))
    });

    let mut server =
        SidebandServer::authenticate_viewer(server_sock, "good-token", expected_uid).await?;
    server.send_frame(&meta1, &rgba1).await?;
    server.send_frame(&meta2, &rgba2).await?;

    let ack1 = server.recv_input().await?;
    let ack2 = server.recv_input().await?;
    assert_eq!(ack1, ViewerInputEvent::AckFrame { frame_id: 1 });
    assert_eq!(ack2, ViewerInputEvent::AckFrame { frame_id: 2 });

    let ((rx_meta1, buf1), (rx_meta2, buf2)) = client_task
        .await
        .map_err(|e| PresentError::Io(e.to_string()))??;
    assert_eq!(rx_meta1, meta1);
    assert_eq!(buf1, rgba1);
    assert_eq!(rx_meta2, meta2);
    assert_eq!(buf2, rgba2);
    Ok(())
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn sideband_auth_times_out_when_peer_sends_no_hello() -> Result<(), PresentError> {
    use std::time::Duration;

    use axp_browser_present::{SIDEBAND_AUTH_TIMEOUT, SidebandServer};
    use tokio::net::UnixStream;

    assert_eq!(SIDEBAND_AUTH_TIMEOUT, Duration::from_secs(5));

    let (server_sock, _client_sock) =
        UnixStream::pair().map_err(|e| PresentError::Io(e.to_string()))?;
    let expected_uid = server_sock
        .peer_cred()
        .map_err(|e| PresentError::Io(e.to_string()))?
        .uid();

    let err = SidebandServer::authenticate_with_timeout(
        server_sock,
        "good-token",
        expected_uid,
        Duration::from_millis(50),
    )
    .await
    .err()
    .expect("idle peer must time out during authentication");
    assert!(matches!(err, PresentError::AuthFailed(_)));
    Ok(())
}

#[cfg(target_os = "linux")]
#[test]
fn validate_sideband_dir_checks_mode_and_symlink() -> Result<(), PresentError> {
    use std::os::unix::fs::PermissionsExt;

    use axp_browser_present::validate_sideband_dir;

    let base = std::env::temp_dir().join(format!("axp-sideband-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).map_err(|e| PresentError::Io(e.to_string()))?;

    let bad_dir = base.join("world");
    std::fs::create_dir(&bad_dir).map_err(|e| PresentError::Io(e.to_string()))?;
    std::fs::set_permissions(&bad_dir, std::fs::Permissions::from_mode(0o777))
        .map_err(|e| PresentError::Io(e.to_string()))?;
    let bad_err = validate_sideband_dir(&bad_dir).expect_err("0o777 dir must be rejected");
    assert!(matches!(bad_err, PresentError::AuthFailed(_)));

    let sticky_dir = base.join("sticky");
    std::fs::create_dir(&sticky_dir).map_err(|e| PresentError::Io(e.to_string()))?;
    std::fs::set_permissions(&sticky_dir, std::fs::Permissions::from_mode(0o1700))
        .map_err(|e| PresentError::Io(e.to_string()))?;
    let sticky_err = validate_sideband_dir(&sticky_dir).expect_err("0o1700 dir must be rejected");
    assert!(matches!(sticky_err, PresentError::AuthFailed(_)));

    let good_dir = base.join("private");
    std::fs::create_dir(&good_dir).map_err(|e| PresentError::Io(e.to_string()))?;
    std::fs::set_permissions(&good_dir, std::fs::Permissions::from_mode(0o700))
        .map_err(|e| PresentError::Io(e.to_string()))?;
    validate_sideband_dir(&good_dir)?;

    let link_path = base.join("link");
    std::os::unix::fs::symlink(&good_dir, &link_path)
        .map_err(|e| PresentError::Io(e.to_string()))?;
    let link_err = validate_sideband_dir(&link_path).expect_err("symlink dir must be rejected");
    assert!(matches!(link_err, PresentError::AuthFailed(_)));

    let _ = std::fs::remove_dir_all(&base);
    Ok(())
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn bind_validated_listener_checks_parent_dir_before_binding() -> Result<(), PresentError> {
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;

    use axp_browser_present::bind_validated_listener;

    let bare_err = bind_validated_listener(Path::new("bare.sock"))
        .expect_err("bare filename without parent dir must fail");
    assert!(matches!(bare_err, PresentError::AuthFailed(_)));

    let base = std::env::temp_dir().join(format!("axp-sideband-bind-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).map_err(|e| PresentError::Io(e.to_string()))?;

    let bad_dir = base.join("world");
    std::fs::create_dir(&bad_dir).map_err(|e| PresentError::Io(e.to_string()))?;
    std::fs::set_permissions(&bad_dir, std::fs::Permissions::from_mode(0o777))
        .map_err(|e| PresentError::Io(e.to_string()))?;
    let bad_sock = bad_dir.join("viewer.sock");
    let bad_err =
        bind_validated_listener(&bad_sock).expect_err("0o777 parent dir must be rejected");
    assert!(matches!(bad_err, PresentError::AuthFailed(_)));
    assert!(
        !bad_sock.exists(),
        "socket must not be created on rejection"
    );

    let good_dir = base.join("private");
    std::fs::create_dir(&good_dir).map_err(|e| PresentError::Io(e.to_string()))?;
    std::fs::set_permissions(&good_dir, std::fs::Permissions::from_mode(0o700))
        .map_err(|e| PresentError::Io(e.to_string()))?;
    let good_sock = good_dir.join("viewer.sock");
    let listener = bind_validated_listener(&good_sock)?;
    assert!(good_sock.exists());
    drop(listener);

    let _ = std::fs::remove_dir_all(&base);
    Ok(())
}

#[test]
fn adaptive_pool_and_remote_pipeline_smoke() -> Result<(), PresentError> {
    use std::time::{Duration, Instant};

    use axp_browser_present::{
        AdaptiveFpsConfig, AdaptiveFpsController, FrameBufferPool, LoopbackStreamTransport,
        ModalitySet, RemoteStreamTransport, SidebandFrameMeta, StreamNegotiation, blit_damage_rgba,
        build_redacted_frame_packet, merge_damage_rects,
    };

    let t0 = Instant::now();
    let mut fps = AdaptiveFpsController::new(AdaptiveFpsConfig {
        max_fps: 30,
        idle_after: Duration::from_millis(200),
    });
    assert_eq!(fps.effective_fps(t0), 0);

    let merged = merge_damage_rects(&[rect(0, 0, 0, 0), rect(1, 1, 2, 2), rect(2, 2, 2, 2)]);
    let damage = merged.ok_or(PresentError::Io("expected merged damage".to_owned()))?;
    fps.record_damage(damage, t0);
    assert_eq!(fps.effective_fps(t0), 30);
    let emitted = fps
        .poll_frame_due(t0)
        .ok_or(PresentError::Io("expected frame due".to_owned()))?;
    assert_eq!(emitted, damage);
    assert_eq!(fps.effective_fps(t0 + Duration::from_millis(250)), 0);

    let mut pool = FrameBufferPool::new(4, 4, 2)?;
    let mut dst = pool.acquire()?;
    let src = vec![0xCCu8; 4 * 4 * 4];
    let copied = blit_damage_rgba(4, 4, &mut dst, &src, emitted)?;
    assert_eq!(copied, 9);

    let transport = LoopbackStreamTransport::new(2);
    let req = StreamNegotiation {
        session_id: "unit-9a".to_owned(),
        modalities: ModalitySet {
            semantic: true,
            image: true,
            video: false,
            audio: false,
            events: true,
        },
        max_fps: 30,
        adaptive_fps: true,
        audio_codec: None,
        video_codec: None,
    };
    assert_eq!(transport.negotiate(&req)?, req);

    let meta = SidebandFrameMeta {
        frame_id: 1,
        viewport_revision: 1,
        width: 4,
        height: 4,
        damage: emitted,
        byte_len: (4 * 4 * 4) as u64,
        devtools: None,
    };
    let packet = build_redacted_frame_packet(
        meta,
        dst.clone(),
        &[SensitiveRect {
            rect: rect(1, 1, 1, 1),
            reason: SensitiveReason::PasswordInput,
        }],
    )?;
    assert!(packet.is_redacted());
    transport.send_redacted_frame(packet)?;
    let received = transport
        .pop_frame()?
        .ok_or(PresentError::Io("expected queued frame".to_owned()))?;
    assert_eq!(&received.rgba()[20..24], &[0x18, 0x18, 0x18, 0xFF]);

    pool.release(dst);
    assert_eq!(pool.in_flight(), 0);
    assert_eq!(pool.free_count(), 1);
    transport.close()?;
    Ok(())
}

fn make_webrtc_peer(
    role: rtcr::IceRole,
    ufrag: &str,
    pwd: &str,
    port: u16,
    tie_breaker: u64,
    keys: ([u8; 16], [u8; 14], [u8; 16], [u8; 14]),
    tag_tsn_ssrc: (u32, u32, u32),
) -> axp_browser_present::WebRtcStreamTransport {
    use std::net::{IpAddr, Ipv4Addr, SocketAddr};

    axp_browser_present::WebRtcStreamTransport::new(axp_browser_present::WebRtcStreamConfig {
        role,
        ice_ufrag: ufrag.to_owned(),
        ice_pwd: pwd.to_owned(),
        local_addr: SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port),
        tie_breaker,
        sctp_port: 5000,
        sctp_tag: tag_tsn_ssrc.0,
        sctp_initial_tsn: tag_tsn_ssrc.1,
        srtp_local_key: keys.0,
        srtp_local_salt: keys.1,
        srtp_remote_key: keys.2,
        srtp_remote_salt: keys.3,
        video_ssrc: tag_tsn_ssrc.2,
    })
}

fn pump_webrtc_pair(
    offerer: &axp_browser_present::WebRtcStreamTransport,
    answerer: &axp_browser_present::WebRtcStreamTransport,
    now: std::time::Instant,
) -> Result<(), PresentError> {
    for _ in 0..8 {
        let mut moved = false;
        for d in offerer.drain_outbound()? {
            let incoming = axp_browser_present::WebRtcDatagram {
                local: d.remote,
                remote: d.local,
                payload: d.payload,
            };
            answerer.handle_datagram(incoming, now)?;
            moved = true;
        }
        for d in answerer.drain_outbound()? {
            let incoming = axp_browser_present::WebRtcDatagram {
                local: d.remote,
                remote: d.local,
                payload: d.payload,
            };
            offerer.handle_datagram(incoming, now)?;
            moved = true;
        }
        if !moved {
            break;
        }
    }
    Ok(())
}

#[test]
fn rtcr_webrtc_stream_sdp_srtp_and_datachannel_roundtrip() -> Result<(), PresentError> {
    use std::time::Instant;

    use axp_browser_present::{
        ModalitySet, RemoteStreamTransport, SidebandFrameMeta, StreamNegotiation,
        build_redacted_frame_packet,
    };

    let (key_ab, salt_ab, key_ba, salt_ba) =
        ([0x11_u8; 16], [0x22_u8; 14], [0x33_u8; 16], [0x44_u8; 14]);
    let offerer = make_webrtc_peer(
        rtcr::IceRole::Controlling,
        "ufragA",
        "passwordA123456789012345",
        40001,
        1,
        (key_ab, salt_ab, key_ba, salt_ba),
        (0x1111_2222, 100, 1001),
    );
    let answerer = make_webrtc_peer(
        rtcr::IceRole::Controlled,
        "ufragB",
        "passwordB123456789012345",
        40002,
        2,
        (key_ba, salt_ba, key_ab, salt_ab),
        (0x3333_4444, 200, 1002),
    );

    let offer_sdp = offerer.local_sdp()?;
    let answer_sdp = answerer.local_sdp()?;
    assert!(offer_sdp.contains("v=0"));
    assert!(answer_sdp.contains("a=ice-ufrag:ufragB"));
    offerer.set_remote_sdp(&answer_sdp)?;
    answerer.set_remote_sdp(&offer_sdp)?;

    let negotiated = offerer.negotiate(&StreamNegotiation {
        session_id: "rtc-test".to_owned(),
        modalities: ModalitySet {
            video: true,
            events: true,
            ..ModalitySet::default()
        },
        max_fps: 30,
        adaptive_fps: true,
        audio_codec: None,
        video_codec: Some("raw-rgba".to_owned()),
    })?;
    assert_eq!(negotiated.max_fps, 30);

    let now = Instant::now();
    offerer.start(now)?;
    answerer.start(now)?;
    offerer.handle_timeout(now + std::time::Duration::from_millis(1))?;
    pump_webrtc_pair(&offerer, &answerer, now)?;

    assert_eq!(offerer.session_state()?, rtcr::SessionState::Connected);
    assert_eq!(answerer.session_state()?, rtcr::SessionState::Connected);

    // SRTP encrypted RedactedFramePacket roundtrip.
    let meta = SidebandFrameMeta {
        frame_id: 1,
        viewport_revision: 1,
        width: 2,
        height: 2,
        byte_len: 16,
        damage: DamageRect {
            x: 0,
            y: 0,
            width: 2,
            height: 2,
        },
        devtools: None,
    };
    let packet = build_redacted_frame_packet(meta, vec![0xAB_u8; 16], &[])?;
    offerer.send_redacted_frame(packet)?;
    pump_webrtc_pair(&offerer, &answerer, now)?;

    let received = answerer
        .pop_media_payload()?
        .expect("answerer must receive decrypted media payload");
    assert!(received.len() > 16);

    // SCTP DataChannel control message roundtrip.
    offerer.open_control_channel("control")?;
    pump_webrtc_pair(&offerer, &answerer, now)?;
    offerer.send_control_message("ping-control")?;
    pump_webrtc_pair(&offerer, &answerer, now)?;
    assert_eq!(
        answerer.pop_control_message()?,
        Some("ping-control".to_owned())
    );

    offerer.close()?;
    answerer.close()?;
    Ok(())
}

fn sample_4x2_rgba() -> Vec<u8> {
    let mut src = Vec::with_capacity(4 * 2 * 4);
    for y in 0..2u8 {
        for x in 0..4u8 {
            src.extend_from_slice(&[x * 40, y * 100, x + y, 255]);
        }
    }
    src
}

#[test]
fn crop_rgba_valid_and_invalid_regions() -> Result<(), PresentError> {
    use axp_browser_present::crop_rgba;

    let src = sample_4x2_rgba();
    let (cw, ch, cropped) = crop_rgba(4, 2, &src, rect(1, 0, 2, 2))?;
    assert_eq!((cw, ch), (2, 2));
    assert_eq!(&cropped[0..4], &[40, 0, 1, 255]);
    assert_eq!(&cropped[12..16], &[80, 100, 3, 255]);

    assert!(matches!(
        crop_rgba(4, 2, &src, rect(0, 0, 0, 1)),
        Err(PresentError::InvalidRegion { .. })
    ));
    assert!(matches!(
        crop_rgba(4, 2, &src, rect(3, 0, 2, 1)),
        Err(PresentError::InvalidRegion { .. })
    ));
    Ok(())
}

#[test]
fn downscale_rgba_preserves_aspect_ratio() -> Result<(), PresentError> {
    use axp_browser_present::downscale_rgba_max_side;

    let src = sample_4x2_rgba();
    let (nw, nh, same) = downscale_rgba_max_side(4, 2, &src, 8)?;
    assert_eq!((nw, nh), (4, 2));
    assert_eq!(same, src);

    let (dw, dh, scaled) = downscale_rgba_max_side(4, 2, &src, 2)?;
    assert_eq!((dw, dh), (2, 1));
    assert_eq!(scaled.len(), 2 * 4);
    assert!(matches!(
        downscale_rgba_max_side(4, 2, &src, 0),
        Err(PresentError::InvalidRegion { .. })
    ));
    Ok(())
}

#[test]
fn png_encode_and_budget_enforcement() -> Result<(), PresentError> {
    use axp_browser_present::{
        DEFAULT_CAPTURE_MAX_SIDE, HARD_CAPTURE_MAX_SIDE, MAX_ENCODED_CAPTURE_BYTES, crop_rgba,
        encode_rgba_png,
    };

    assert_eq!(DEFAULT_CAPTURE_MAX_SIDE, 1_536);
    assert_eq!(HARD_CAPTURE_MAX_SIDE, 2_048);
    assert_eq!(MAX_ENCODED_CAPTURE_BYTES, 1_536 * 1_024);

    let (cw, ch, cropped) = crop_rgba(4, 2, &sample_4x2_rgba(), rect(1, 0, 2, 2))?;
    let png = encode_rgba_png(cw, ch, &cropped, MAX_ENCODED_CAPTURE_BYTES)?;
    assert_eq!(&png[0..8], b"\x89PNG\r\n\x1a\n");
    assert_eq!(&png[12..16], b"IHDR");
    assert_eq!(u32::from_be_bytes([png[16], png[17], png[18], png[19]]), 2);
    assert_eq!(u32::from_be_bytes([png[20], png[21], png[22], png[23]]), 2);
    assert_eq!(png[24], 8);
    assert_eq!(png[25], 6);
    assert_eq!(&png[png.len() - 8..png.len() - 4], b"IEND");

    assert!(matches!(
        encode_rgba_png(cw, ch, &cropped, 16),
        Err(PresentError::EncodedSizeExceeded { .. })
    ));
    Ok(())
}
