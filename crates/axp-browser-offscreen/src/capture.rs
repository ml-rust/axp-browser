//! Bounded concurrency guard and multi-target PNG capture router for [`OffscreenWindow`].

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use axp_browser_compositor::{
    CaptureTarget, CompositorError, OverlayKind, finalize_agent_capture, stitch_full_page,
};
use axp_browser_present::{DamageRect, MAX_ENCODED_CAPTURE_BYTES, SensitiveRect};
use axp_browser_ui::PixelRect;
use sha2::{Digest, Sha256};

use crate::error::OffscreenError;
use crate::recorder::to_hex_lower;
use crate::session::OffscreenWindow;

const DEFAULT_MAX_CONCURRENT_CAPTURES: usize = 4;

/// Bounded atomic semaphore limiting concurrent offscreen captures.
#[derive(Debug)]
pub struct CaptureGuard {
    max_concurrent: usize,
    active: AtomicUsize,
}

impl Default for CaptureGuard {
    fn default() -> Self {
        Self::new(DEFAULT_MAX_CONCURRENT_CAPTURES)
    }
}

impl CaptureGuard {
    /// Construct a new guard allowing at most `max_concurrent` active permits.
    #[must_use]
    pub fn new(max_concurrent: usize) -> Self {
        Self {
            max_concurrent: max_concurrent.max(1),
            active: AtomicUsize::new(0),
        }
    }

    /// Return the current number of active capture permits.
    #[must_use]
    pub fn in_flight(&self) -> usize {
        self.active.load(Ordering::Acquire)
    }

    /// Attempt to acquire a capture permit without blocking.
    pub fn try_acquire(&self) -> Result<CapturePermit<'_>, OffscreenError> {
        self.try_acquire_slot()?;
        Ok(CapturePermit { guard: self })
    }

    /// Attempt to acquire an owned capture permit without blocking.
    pub fn try_acquire_owned(self: &Arc<Self>) -> Result<OwnedCapturePermit, OffscreenError> {
        self.try_acquire_slot()?;
        Ok(OwnedCapturePermit {
            guard: Arc::clone(self),
        })
    }

    fn try_acquire_slot(&self) -> Result<(), OffscreenError> {
        let mut current = self.active.load(Ordering::Acquire);
        loop {
            if current >= self.max_concurrent {
                return Err(OffscreenError::ConcurrencyLimit(current));
            }
            match self.active.compare_exchange_weak(
                current,
                current + 1,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => return Ok(()),
                Err(observed) => current = observed,
            }
        }
    }
}

/// RAII permit released automatically when dropped.
#[derive(Debug)]
pub struct CapturePermit<'a> {
    guard: &'a CaptureGuard,
}

impl Drop for CapturePermit<'_> {
    fn drop(&mut self) {
        self.guard.active.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Owned RAII permit released automatically when dropped.
#[derive(Debug)]
pub struct OwnedCapturePermit {
    guard: Arc<CaptureGuard>,
}

impl Drop for OwnedCapturePermit {
    fn drop(&mut self) {
        self.guard.active.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Encoded PNG capture result with revision metadata and SHA-256 integrity digest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptureOutput {
    /// Output PNG width in pixels.
    pub width: u32,
    /// Output PNG height in pixels.
    pub height: u32,
    /// Encoded PNG bytes.
    pub png_bytes: Vec<u8>,
    /// Number of sensitive regions masked prior to cropping.
    pub redacted_regions: usize,
    /// Window frame revision captured.
    pub frame_rev: u64,
    /// Lowercase hex SHA-256 digest of `png_bytes`.
    pub sha256_hex: String,
}

/// Capture any supported [`CaptureTarget`] from `window` with mask-before-crop redaction.
pub fn capture_target(
    window: &OffscreenWindow,
    target: &CaptureTarget,
    sensitive_rects: &[SensitiveRect],
    max_side: u32,
    full_page_slices: Option<&[(u32, &[u8])]>,
) -> Result<CaptureOutput, OffscreenError> {
    if let CaptureTarget::Record { .. } = target {
        return Err(OffscreenError::Compositor(CompositorError::InvalidTarget(
            "use SessionRecorder for CaptureTarget::Record".to_owned(),
        )));
    }

    if let CaptureTarget::FullPage { max_height } = target {
        return capture_full_page(
            window,
            sensitive_rects,
            max_side,
            *max_height,
            full_page_slices,
        );
    }

    let frame = window.render_frame()?;
    let crop = resolve_crop_rect(window, &frame.layout, target)?;
    let encoded = finalize_agent_capture(
        frame.width,
        frame.height,
        frame.rgba,
        sensitive_rects,
        crop,
        max_side,
        MAX_ENCODED_CAPTURE_BYTES,
    )?;

    let sha256_hex = to_hex_lower(&Sha256::digest(&encoded.png_bytes));
    Ok(CaptureOutput {
        width: encoded.width,
        height: encoded.height,
        png_bytes: encoded.png_bytes,
        redacted_regions: encoded.redacted_regions,
        frame_rev: frame.frame_rev,
        sha256_hex,
    })
}

fn capture_full_page(
    window: &OffscreenWindow,
    sensitive_rects: &[SensitiveRect],
    max_side: u32,
    max_height: Option<u32>,
    full_page_slices: Option<&[(u32, &[u8])]>,
) -> Result<CaptureOutput, OffscreenError> {
    let (frame_w, frame_h, rgba) = match full_page_slices {
        Some(slices) if !slices.is_empty() => {
            let total_h = slices.iter().try_fold(0u32, |acc, (h, _)| {
                acc.checked_add(*h).ok_or_else(|| {
                    OffscreenError::BudgetExceeded("full-page slice height overflow".to_owned())
                })
            })?;
            let stitched = stitch_full_page(slices, window.width, total_h, max_height)?;
            (window.width, total_h, stitched)
        }
        _ => {
            let frame = window.render_frame()?;
            let _ = stitch_full_page(
                &[(frame.height, &frame.rgba)],
                frame.width,
                frame.height,
                max_height,
            )?;
            (frame.width, frame.height, frame.rgba)
        }
    };

    let encoded = finalize_agent_capture(
        frame_w,
        frame_h,
        rgba,
        sensitive_rects,
        None,
        max_side,
        MAX_ENCODED_CAPTURE_BYTES,
    )?;
    let sha256_hex = to_hex_lower(&Sha256::digest(&encoded.png_bytes));
    Ok(CaptureOutput {
        width: encoded.width,
        height: encoded.height,
        png_bytes: encoded.png_bytes,
        redacted_regions: encoded.redacted_regions,
        frame_rev: window.frame_rev,
        sha256_hex,
    })
}

fn resolve_crop_rect(
    window: &OffscreenWindow,
    layout: &axp_browser_ui::ChromeLayout,
    target: &CaptureTarget,
) -> Result<Option<DamageRect>, OffscreenError> {
    match target {
        CaptureTarget::Window => Ok(None),
        CaptureTarget::Chrome => {
            let chrome_h = layout.content.y.max(1).min(window.height);
            Ok(Some(to_damage_rect(PixelRect {
                x: 0,
                y: 0,
                width: window.width,
                height: chrome_h,
            })))
        }
        CaptureTarget::Viewport => Ok(Some(to_damage_rect(layout.content))),
        CaptureTarget::Control { target_ref } => {
            let node = window
                .control_tree
                .find_by_id(target_ref)
                .ok_or_else(|| OffscreenError::UnknownControl(target_ref.clone()))?;
            Ok(Some(to_damage_rect(node.bounds)))
        }
        CaptureTarget::Modal => find_overlay_rect(window, OverlayKind::Modal, "modal"),
        CaptureTarget::ContextMenu => {
            find_overlay_rect(window, OverlayKind::ContextMenu, "context_menu")
        }
        CaptureTarget::DevTools => layout
            .devtools_dock
            .map(|r| Some(to_damage_rect(r)))
            .ok_or_else(|| OffscreenError::MissingOverlay("devtools".to_owned())),
        CaptureTarget::Tab { tab_id, window_id } => {
            if let Some(wid) = window_id
                && *wid != window.window_id
            {
                return Err(OffscreenError::UnknownWindow(*wid));
            }
            let (_, rect) = layout
                .panes
                .iter()
                .find(|(id, _)| *id == *tab_id)
                .ok_or(OffscreenError::UnknownTab(*tab_id))?;
            Ok(Some(to_damage_rect(*rect)))
        }
        CaptureTarget::FullPage { .. } | CaptureTarget::Record { .. } => {
            Err(OffscreenError::Compositor(CompositorError::InvalidTarget(
                "unexpected target in resolve_crop_rect".to_owned(),
            )))
        }
    }
}

fn find_overlay_rect(
    window: &OffscreenWindow,
    kind: OverlayKind,
    name: &str,
) -> Result<Option<DamageRect>, OffscreenError> {
    window
        .active_overlays
        .iter()
        .find(|layer| layer.kind == kind)
        .map(|layer| Some(to_damage_rect(layer.rect)))
        .ok_or_else(|| OffscreenError::MissingOverlay(name.to_owned()))
}

const fn to_damage_rect(rect: PixelRect) -> DamageRect {
    DamageRect {
        x: rect.x,
        y: rect.y,
        width: rect.width,
        height: rect.height,
    }
}
