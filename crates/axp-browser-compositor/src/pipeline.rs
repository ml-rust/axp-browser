//! Capture target taxonomy, mandatory mask-before-crop PNG pipeline, and
//! full-page slice stitching with hard budget guards.

use axp_browser_present::{
    DamageRect, SensitiveRect, crop_rgba, downscale_rgba_max_side_cow, encode_rgba_png,
    mask_rgba_for_agent, validate_canvas_budget,
};
use serde::{Deserialize, Serialize};

use crate::error::CompositorError;

/// Hard maximum vertical height (in pixels) allowed for stitched full-page captures.
pub const MAX_FULL_PAGE_HEIGHT: u32 = 16_384;

/// Action requested for [`CaptureTarget::Record`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum RecordAction {
    /// Start a disk-backed recording stream at `fps` up to `max_duration_secs`.
    Start {
        /// Requested frame rate in frames per second.
        fps: u8,
        /// Maximum recording duration in seconds.
        max_duration_secs: u32,
    },
    /// Stop an active recording session and finalize its artifact on disk.
    Stop {
        /// Identifier of the recording session to stop.
        recording_id: String,
    },
}

/// Complete taxonomy of agent-addressable browser capture targets.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "target", rename_all = "snake_case")]
pub enum CaptureTarget {
    /// Full window including chrome, web panes, and overlays.
    Window,
    /// Browser chrome band excluding the primary content region.
    Chrome,
    /// Active tab content viewport.
    Viewport,
    /// Vertically stitched full-page capture bounded by [`MAX_FULL_PAGE_HEIGHT`].
    FullPage {
        /// Optional caller-supplied height cap clamped to [`MAX_FULL_PAGE_HEIGHT`].
        max_height: Option<u32>,
    },
    /// Single discoverable control referenced by its opaque `target_ref`.
    Control {
        /// Opaque control handle from the unified control tree.
        target_ref: String,
    },
    /// Currently open modal overlay dialog.
    Modal,
    /// Currently open context menu overlay.
    ContextMenu,
    /// Currently open DevTools dock panel.
    DevTools,
    /// Specific tab surface optionally scoped to `window_id`.
    Tab {
        /// Tab identifier to capture.
        tab_id: u64,
        /// Optional owning window identifier.
        window_id: Option<u64>,
    },
    /// Start or stop a streaming session recording.
    Record {
        /// Recording lifecycle action.
        action: RecordAction,
    },
}

/// Encoded PNG capture output produced by [`finalize_agent_capture`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncodedCapture {
    /// Output PNG width in pixels after cropping and downscaling.
    pub width: u32,
    /// Output PNG height in pixels after cropping and downscaling.
    pub height: u32,
    /// Encoded PNG byte payload.
    pub png_bytes: Vec<u8>,
    /// Number of sensitive regions redacted prior to cropping.
    pub redacted_regions: usize,
}

/// Enforce budget checks, **mask-before-crop** redaction, optional crop,
/// deterministic downscale, and bounded PNG encoding.
pub fn finalize_agent_capture(
    frame_w: u32,
    frame_h: u32,
    mut rgba: Vec<u8>,
    sensitive_rects: &[SensitiveRect],
    crop: Option<DamageRect>,
    max_side: u32,
    max_encoded_bytes: usize,
) -> Result<EncodedCapture, CompositorError> {
    let _ = validate_canvas_budget(frame_w, frame_h).map_err(|err| {
        CompositorError::BudgetExceeded {
            width: frame_w,
            height: frame_h,
            reason: err.to_string(),
        }
    })?;

    let redacted_regions = mask_rgba_for_agent(frame_w, frame_h, &mut rgba, sensitive_rects)
        .map_err(|err| CompositorError::MaskFailed(err.to_string()))?;

    let (work_w, work_h, work_rgba) = match crop {
        Some(region) => {
            if region.width == 0 || region.height == 0 {
                return Err(CompositorError::EmptyRegion(
                    "crop width and height must be >= 1".to_owned(),
                ));
            }
            crop_rgba(frame_w, frame_h, &rgba, region)
                .map_err(|err| CompositorError::EncodeFailed(err.to_string()))?
        }
        None => (frame_w, frame_h, rgba),
    };

    let (out_w, out_h, scaled) = downscale_rgba_max_side_cow(work_w, work_h, &work_rgba, max_side)
        .map_err(|err| CompositorError::EncodeFailed(err.to_string()))?;

    let png_bytes = encode_rgba_png(out_w, out_h, scaled.as_ref(), max_encoded_bytes)
        .map_err(|err| CompositorError::EncodeFailed(err.to_string()))?;

    Ok(EncodedCapture {
        width: out_w,
        height: out_h,
        png_bytes,
        redacted_regions,
    })
}

/// Stitch vertical RGBA8 viewport slices into a single full-page RGBA8 buffer.
///
/// Rejects `total_height` exceeding [`MAX_FULL_PAGE_HEIGHT`] or `max_height`,
/// and enforces [`validate_canvas_budget`] on the resulting canvas dimensions.
pub fn stitch_full_page(
    slices: &[(u32, &[u8])],
    total_width: u32,
    total_height: u32,
    max_height: Option<u32>,
) -> Result<Vec<u8>, CompositorError> {
    if total_width == 0 || total_height == 0 {
        return Err(CompositorError::EmptyRegion(
            "full-page dimensions must be >= 1".to_owned(),
        ));
    }

    let limit = max_height
        .map(|h| h.min(MAX_FULL_PAGE_HEIGHT))
        .unwrap_or(MAX_FULL_PAGE_HEIGHT);
    if total_height > limit {
        return Err(CompositorError::BudgetExceeded {
            width: total_width,
            height: total_height,
            reason: format!("total_height ({total_height}) exceeds limit ({limit})"),
        });
    }

    let total_bytes = validate_canvas_budget(total_width, total_height).map_err(|err| {
        CompositorError::BudgetExceeded {
            width: total_width,
            height: total_height,
            reason: err.to_string(),
        }
    })?;
    let total_len = usize::try_from(total_bytes).map_err(|_| CompositorError::BudgetExceeded {
        width: total_width,
        height: total_height,
        reason: "full-page buffer overflows usize".to_owned(),
    })?;

    let mut out = vec![0u8; total_len];
    let row_bytes = (total_width as usize).saturating_mul(4);
    let mut cursor_y = 0u32;

    for (slice_h, slice_rgba) in slices {
        let expected = (*slice_h as usize).checked_mul(row_bytes).ok_or_else(|| {
            CompositorError::InvalidTarget("full-page slice size overflow".to_owned())
        })?;
        if slice_rgba.len() != expected {
            return Err(CompositorError::InvalidTarget(format!(
                "slice height {slice_h} expected {expected} bytes, got {}",
                slice_rgba.len()
            )));
        }
        let end_y =
            cursor_y
                .checked_add(*slice_h)
                .ok_or_else(|| CompositorError::BudgetExceeded {
                    width: total_width,
                    height: total_height,
                    reason: "slice height sum overflow".to_owned(),
                })?;
        if end_y > total_height {
            return Err(CompositorError::BudgetExceeded {
                width: total_width,
                height: end_y,
                reason: format!(
                    "stitched slice height {end_y} exceeds total_height {total_height}"
                ),
            });
        }
        let dst_start = (cursor_y as usize).saturating_mul(row_bytes);
        let dst_end = dst_start + expected;
        if let Some(dst) = out.get_mut(dst_start..dst_end) {
            dst.copy_from_slice(slice_rgba);
        }
        cursor_y = end_y;
    }

    Ok(out)
}
