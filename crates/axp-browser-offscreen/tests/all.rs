//! Headless integration tests for `axp-browser-offscreen` covering all 10
//! `CaptureTarget` variants, missing overlay errors, recorder disk streaming,
//! FPS cap / drop backpressure, and bounded capture concurrency.

use axp_browser_compositor::{
    CaptureTarget, OverlayKind, OverlayLayer, RecordAction, WebPaneSurface,
};
use axp_browser_offscreen::{
    CaptureGuard, MAX_QUEUED_FRAMES, MAX_RECORD_DURATION_SECS, MAX_RECORD_FPS, OffscreenError,
    OffscreenWindow, SessionRecorder, capture_target,
};
use axp_browser_present::{DamageRect, SensitiveReason, SensitiveRect};
use axp_browser_ui::{LayoutInput, PixelRect, TabLayoutItem};

const PNG_SIG: &[u8; 8] = b"\x89PNG\r\n\x1a\n";

fn fixture_window() -> OffscreenWindow {
    let mut win = OffscreenWindow::new(1, 800, 600);
    let input = LayoutInput {
        window_id: 1,
        tabs: vec![TabLayoutItem {
            tab_id: 10,
            title: "Fixture".to_owned(),
            url: "https://example.test/".to_owned(),
            active: true,
            agent_active: false,
        }],
        devtools_open: true,
        ..LayoutInput::default()
    };
    win.set_layout_input(input);
    win.set_web_pane(WebPaneSurface {
        tab_id: 10,
        width: 320,
        height: 240,
        rgba: vec![0x44u8; 320 * 240 * 4],
    });
    win.set_overlay(OverlayLayer {
        kind: OverlayKind::Modal,
        rect: PixelRect {
            x: 240,
            y: 180,
            width: 160,
            height: 100,
        },
        label: "Confirm".to_owned(),
        fill_rgba: None,
    });
    win.set_overlay(OverlayLayer {
        kind: OverlayKind::ContextMenu,
        rect: PixelRect {
            x: 420,
            y: 180,
            width: 120,
            height: 120,
        },
        label: "Menu".to_owned(),
        fill_rgba: None,
    });
    win
}

#[test]
fn captures_all_ten_target_variants() {
    let mut win = fixture_window();
    let target_ref = win
        .control_tree
        .nodes()
        .first()
        .expect("control tree should not be empty")
        .id
        .clone();
    let (cx, cy) = win.control_tree.nodes()[0].bounds.center();
    assert!(win.apply_pointer_move(cx, cy).is_some());
    let _ = win.apply_click(cx, cy);
    win.advance_clock(16);

    let sensitive = [SensitiveRect {
        rect: DamageRect {
            x: 0,
            y: 0,
            width: 24,
            height: 24,
        },
        reason: SensitiveReason::PasswordInput,
    }];
    let slice = vec![0x66u8; (800 * 64 * 4) as usize];
    let slices = [(64u32, slice.as_slice()), (64u32, slice.as_slice())];

    let targets = [
        CaptureTarget::Window,
        CaptureTarget::Chrome,
        CaptureTarget::Viewport,
        CaptureTarget::FullPage {
            max_height: Some(256),
        },
        CaptureTarget::Control { target_ref },
        CaptureTarget::Modal,
        CaptureTarget::ContextMenu,
        CaptureTarget::DevTools,
        CaptureTarget::Tab {
            tab_id: 10,
            window_id: Some(1),
        },
    ];

    for target in &targets {
        let out = capture_target(
            &win,
            target,
            &sensitive,
            1_024,
            matches!(target, CaptureTarget::FullPage { .. }).then_some(slices.as_slice()),
        )
        .expect("capture target should succeed");
        assert!(out.png_bytes.starts_with(PNG_SIG));
        assert!(out.width > 0 && out.height > 0);
        assert_eq!(out.frame_rev, win.frame_rev);
        assert_eq!(out.redacted_regions, 1);
        assert_eq!(out.sha256_hex.len(), 64);
    }

    let record_err = capture_target(
        &win,
        &CaptureTarget::Record {
            action: RecordAction::Start {
                fps: 15,
                max_duration_secs: 10,
            },
        },
        &sensitive,
        1_024,
        None,
    )
    .expect_err("Record target should direct callers to SessionRecorder");
    assert!(matches!(record_err, OffscreenError::Compositor(_)));
}

#[test]
fn missing_overlays_and_unknown_refs_return_errors() {
    let win = OffscreenWindow::new(1, 800, 600);
    assert!(matches!(
        capture_target(&win, &CaptureTarget::Modal, &[], 512, None),
        Err(OffscreenError::MissingOverlay(_))
    ));
    assert!(matches!(
        capture_target(&win, &CaptureTarget::ContextMenu, &[], 512, None),
        Err(OffscreenError::MissingOverlay(_))
    ));
    assert!(matches!(
        capture_target(&win, &CaptureTarget::DevTools, &[], 512, None),
        Err(OffscreenError::MissingOverlay(_))
    ));
    assert!(matches!(
        capture_target(
            &win,
            &CaptureTarget::Control {
                target_ref: "opaque:missing".to_owned()
            },
            &[],
            512,
            None,
        ),
        Err(OffscreenError::UnknownControl(_))
    ));
    assert!(matches!(
        capture_target(
            &win,
            &CaptureTarget::Tab {
                tab_id: 999,
                window_id: Some(1)
            },
            &[],
            512,
            None,
        ),
        Err(OffscreenError::UnknownTab(999))
    ));
    assert!(matches!(
        capture_target(
            &win,
            &CaptureTarget::Tab {
                tab_id: 1,
                window_id: Some(99)
            },
            &[],
            512,
            None,
        ),
        Err(OffscreenError::UnknownWindow(99))
    ));
}

#[test]
fn session_recorder_streams_to_disk_with_caps_and_backpressure() {
    let path = std::env::temp_dir().join(format!(
        "axp-browser-offscreen-rec-{}.bin",
        std::process::id()
    ));
    let mut rec = SessionRecorder::new();
    let rec_id = rec
        .start(path.clone(), 120, 999)
        .expect("start should succeed");
    assert!(rec.is_active());
    assert_eq!(rec.active_fps(), Some(MAX_RECORD_FPS));
    assert_eq!(
        rec.active_max_duration_secs(),
        Some(MAX_RECORD_DURATION_SECS)
    );

    for i in 0..MAX_QUEUED_FRAMES {
        assert!(
            rec.enqueue_frame(vec![i as u8; 16])
                .expect("enqueue should succeed")
        );
    }
    // Queue is full; additional chunk must drop cleanly.
    assert!(
        !rec.enqueue_frame(vec![0xFFu8; 16])
            .expect("drop should not error")
    );
    assert_eq!(rec.dropped_frames(), 1);
    assert_eq!(rec.queued_frames(), MAX_QUEUED_FRAMES);

    let artifact = rec.stop(&rec_id).expect("stop should succeed");
    assert_eq!(artifact.frame_count, MAX_QUEUED_FRAMES as u64);
    assert_eq!(artifact.dropped_frames, 1);
    assert_eq!(artifact.byte_len, (MAX_QUEUED_FRAMES as u64) * (4 + 16));
    assert_eq!(artifact.sha256_hex.len(), 64);
    assert!(artifact.path.exists());
    let _ = std::fs::remove_file(&path);
}

#[test]
fn capture_guard_enforces_concurrency_limit() {
    let guard = CaptureGuard::new(2);
    let p1 = guard.try_acquire().expect("first permit");
    let p2 = guard.try_acquire().expect("second permit");
    assert_eq!(guard.in_flight(), 2);
    assert!(matches!(
        guard.try_acquire(),
        Err(OffscreenError::ConcurrencyLimit(2))
    ));
    drop(p1);
    assert_eq!(guard.in_flight(), 1);
    let _p3 = guard.try_acquire().expect("third permit after release");
    drop(p2);
}

#[test]
fn four_mode_differential_daily_driver_sequence_passes() {
    use axp_browser_offscreen::run_four_mode_differential;
    use axp_browser_ui::UiCommand;

    let commands = [
        UiCommand::TabsCreate,
        UiCommand::OmniboxFocus,
        UiCommand::OmniboxSubmit {
            text: "https://example.org".to_owned(),
        },
        UiCommand::UiThemeToggle,
        UiCommand::UiSidebarToggleMode,
        UiCommand::DevToolsFocus,
        UiCommand::UiProfileSwitcherToggle,
        UiCommand::ControlTakeoverHuman,
    ];

    let result = run_four_mode_differential(&commands, 1280, 800)
        .expect("four-mode differential run should succeed");
    assert!(
        result.passed,
        "unexpected mismatches: {:?}",
        result.mismatches
    );
    assert!(result.mismatches.is_empty());
    assert_eq!(result.snapshots.len(), 4);

    let baseline_hash = &result.snapshots[0].frame_sha256;
    assert_eq!(baseline_hash.len(), 64);
    for snap in &result.snapshots[1..] {
        assert_eq!(&snap.frame_sha256, baseline_hash);
        assert_eq!(snap.final_state, result.snapshots[0].final_state);
        assert_eq!(snap.controls, result.snapshots[0].controls);
        assert_eq!(snap.layout, result.snapshots[0].layout);
        assert_eq!(snap.a11y, result.snapshots[0].a11y);
    }
}

#[test]
fn four_mode_differential_empty_sequence_matches() {
    use axp_browser_offscreen::run_four_mode_differential;

    let result = run_four_mode_differential(&[], 1280, 800)
        .expect("empty four-mode differential run should succeed");
    assert!(result.passed);
    assert!(result.mismatches.is_empty());
    assert_eq!(result.snapshots.len(), 4);
    let baseline_hash = &result.snapshots[0].frame_sha256;
    assert_eq!(baseline_hash.len(), 64);
    for snap in &result.snapshots[1..] {
        assert_eq!(&snap.frame_sha256, baseline_hash);
    }
}
