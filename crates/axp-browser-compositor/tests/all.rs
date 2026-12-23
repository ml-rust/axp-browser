//! Integration tests for `axp-browser-compositor`.

use axp_browser_compositor::{
    CompositorError, CompositorFrameInput, MAX_FULL_PAGE_HEIGHT, OverlayKind, OverlayLayer,
    WebPaneSurface, composite_frame, finalize_agent_capture, stitch_full_page,
};
use axp_browser_present::{
    DamageRect, MAX_ENCODED_CAPTURE_BYTES, SensitiveReason, SensitiveRect, decode_rgba_png,
};
use axp_browser_ui::{LayoutInput, PixelRect, TabLayoutItem};

#[test]
fn mask_before_crop_redacts_surviving_pixels() {
    let w = 64u32;
    let h = 64u32;
    let rgba = vec![0xFFu8; (w * h * 4) as usize];
    let sensitive = [SensitiveRect {
        rect: DamageRect {
            x: 10,
            y: 10,
            width: 20,
            height: 20,
        },
        reason: SensitiveReason::PasswordInput,
    }];
    let crop = DamageRect {
        x: 20,
        y: 20,
        width: 20,
        height: 20,
    };

    let capture = finalize_agent_capture(
        w,
        h,
        rgba,
        &sensitive,
        Some(crop),
        1_024,
        MAX_ENCODED_CAPTURE_BYTES,
    )
    .expect("capture should succeed");

    assert_eq!(capture.redacted_regions, 1);
    assert_eq!(capture.width, 20);
    assert_eq!(capture.height, 20);

    let (dec_w, dec_h, decoded) =
        decode_rgba_png(&capture.png_bytes).expect("output PNG should decode");
    assert_eq!((dec_w, dec_h), (20, 20));
    // Pixel (0, 0) in cropped image corresponds to (20, 20) in original (inside sensitive rect).
    assert_eq!(&decoded[0..4], &[0x18, 0x18, 0x18, 0xFF]);
    // Pixel (19, 19) in cropped image corresponds to (39, 39) in original (outside sensitive rect).
    let last = ((19 * 20 + 19) * 4) as usize;
    assert_eq!(&decoded[last..last + 4], &[0xFF, 0xFF, 0xFF, 0xFF]);
}

#[test]
fn full_page_budget_guard_rejects_excess_height() {
    let slice = vec![0u8; (16 * 8 * 4) as usize];
    let err = stitch_full_page(&[(8, &slice)], 16, MAX_FULL_PAGE_HEIGHT + 1, None)
        .expect_err("height above MAX_FULL_PAGE_HEIGHT must fail");
    assert!(matches!(err, CompositorError::BudgetExceeded { .. }));
}

#[test]
fn composite_frame_renders_chrome_pane_and_overlay() {
    let layout_input = LayoutInput {
        window_id: 1,
        tabs: vec![TabLayoutItem {
            tab_id: 7,
            title: "Fixture".to_owned(),
            url: "https://example.test/".to_owned(),
            active: true,
            agent_active: false,
        }],
        ..LayoutInput::default()
    };

    let pane_rgba = vec![0x22u8; (320 * 240 * 4) as usize];
    let panes = [WebPaneSurface {
        tab_id: 7,
        width: 320,
        height: 240,
        rgba: pane_rgba,
    }];
    let modal_rect = PixelRect {
        x: 300,
        y: 200,
        width: 120,
        height: 80,
    };
    let overlays = [OverlayLayer {
        kind: OverlayKind::Modal,
        rect: modal_rect,
        label: "Confirm".to_owned(),
        fill_rgba: None,
    }];

    let frame = composite_frame(&CompositorFrameInput {
        width: 800,
        height: 600,
        layout_input: &layout_input,
        web_panes: &panes,
        overlays: &overlays,
        frame_rev: 42,
    })
    .expect("composite_frame should succeed");

    assert_eq!(frame.width, 800);
    assert_eq!(frame.height, 600);
    assert_eq!(frame.frame_rev, 42);
    assert_eq!(frame.rgba.len(), 800 * 600 * 4);

    // Verify modal interior has distinct non-blank pixels (default modal red).
    let modal_off = ((210 * 800 + 310) * 4) as usize;
    assert_eq!(
        &frame.rgba[modal_off..modal_off + 4],
        &[0xDC, 0x26, 0x26, 0xFF]
    );

    // Verify web pane blitted pixels appear inside the active pane rect.
    let (_, pane_rect) = frame.layout.panes[0];
    let pane_off = (((pane_rect.y + 4) * 800 + pane_rect.x + 4) * 4) as usize;
    assert_eq!(
        &frame.rgba[pane_off..pane_off + 4],
        &[0x22, 0x22, 0x22, 0x22]
    );
}
