//! Consolidated integration smoke tests for `axp-browser-present`.

use axp_browser_present::{
    DEFAULT_VIEWPORT_HEIGHT, DEFAULT_VIEWPORT_WIDTH, DamageRect, LatestFrameQueue,
    MAX_IN_FLIGHT_FRAMES, PendingFrame, PresentError, PresentationMode,
};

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
            damage: DamageRect {
                x: 0,
                y: 0,
                width: 100,
                height: 100,
            },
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
