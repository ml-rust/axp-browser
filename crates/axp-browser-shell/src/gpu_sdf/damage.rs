//! Damage-rect clamping, zero-copy layout math, fallback scratch repacking, and `wgpu` surface
//! capability selection helpers.

use axp_browser_present::{DamageRect, validate_canvas_budget};

use crate::error::ShellError;

/// Alignment required by `wgpu` for `bytes_per_row` in buffer-to-texture copies.
pub const COPY_BYTES_PER_ROW_ALIGNMENT: u32 = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;

/// Packed dirty sub-rectangle buffer aligned for `wgpu::Queue::write_texture`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackedDamageUpload {
    /// Clamped damage rectangle inside the source image.
    pub rect: DamageRect,
    /// Aligned row stride in bytes (multiple of [`COPY_BYTES_PER_ROW_ALIGNMENT`]).
    pub bytes_per_row: u32,
    /// Contiguous packed RGBA8 rows ready for upload.
    pub data: Vec<u8>,
}

/// Diagnostic metadata recorded during `wgpu` adapter selection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GpuDiagnostics {
    /// Human-readable adapter name.
    pub adapter_name: String,
    /// Active `wgpu` graphics backend (Vulkan, Metal, DX12, GL).
    pub backend: wgpu::Backend,
    /// Adapter device classification.
    pub device_type: wgpu::DeviceType,
    /// `true` when the active adapter is hardware-accelerated rather than CPU rasterization.
    pub hardware_accelerated: bool,
    /// `true` when hardware adapter initialization failed and fell back to software rendering.
    pub is_software_fallback: bool,
}

/// Deterministic outcome of a [`crate::gpu::WindowGpuSurface::render_scene`] present attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PresentOutcome {
    /// Frame rendered and presented cleanly.
    Presented,
    /// Frame rendered and presented, but swapchain reported `Suboptimal`; caller should mark
    /// `SURFACE_RESIZE` and schedule a redraw.
    PresentedSuboptimal,
    /// Swapchain reported `Outdated` or `Lost`; surface was reconfigured when non-zero.
    NeedsReconfigure,
    /// Window is occluded; frame skipped.
    SkippedOccluded,
    /// Swapchain acquisition timed out; frame skipped.
    SkippedTimeout,
    /// Surface dimensions are `0x0` (minimized); render skipped.
    SkippedZeroSize,
}

/// Clamp `damage` to `(width, height)`. Returns `None` when the clamped area is empty.
#[must_use]
pub fn clamp_damage_rect(damage: DamageRect, width: u32, height: u32) -> Option<DamageRect> {
    let x = damage.x.min(width);
    let y = damage.y.min(height);
    let max_w = width.saturating_sub(x);
    let max_h = height.saturating_sub(y);
    let w = damage.width.min(max_w);
    let h = damage.height.min(max_h);
    if w == 0 || h == 0 {
        return None;
    }
    Some(DamageRect {
        x,
        y,
        width: w,
        height: h,
    })
}

/// Round `row_bytes` up to the next multiple of [`COPY_BYTES_PER_ROW_ALIGNMENT`].
#[must_use]
pub fn align_bytes_per_row(row_bytes: u32) -> u32 {
    let align = COPY_BYTES_PER_ROW_ALIGNMENT;
    let rem = row_bytes % align;
    if rem == 0 {
        row_bytes
    } else {
        row_bytes.saturating_add(align - rem)
    }
}

/// Compute zero-copy `TexelCopyBufferLayout` parameters `(offset_bytes, bytes_per_row)` for
/// direct `queue.write_texture` upload of `rect` from an RGBA8 image of width `img_width`.
#[must_use]
pub fn direct_damage_layout(img_width: u32, rect: DamageRect) -> Option<(u64, u32)> {
    let row_bytes = img_width.checked_mul(4)?;
    let pixel_offset = u64::from(rect.y)
        .checked_mul(u64::from(img_width))?
        .checked_add(u64::from(rect.x))?;
    let byte_offset = pixel_offset.checked_mul(4)?;
    Some((byte_offset, row_bytes))
}

/// Extract and row-align a dirty RGBA8 sub-rectangle into a newly allocated buffer.
pub fn pack_damage_subrect(
    width: u32,
    height: u32,
    rgba: &[u8],
    damage: DamageRect,
) -> Result<Option<PackedDamageUpload>, ShellError> {
    let expected_len = usize::try_from(
        validate_canvas_budget(width, height)
            .map_err(|err| ShellError::Present(err.to_string()))?,
    )
    .map_err(|_| ShellError::Present("canvas byte length overflow".to_owned()))?;
    if rgba.len() < expected_len {
        return Err(ShellError::Present(format!(
            "rgba buffer too small: got {}, need {expected_len}",
            rgba.len()
        )));
    }
    let Some(rect) = clamp_damage_rect(damage, width, height) else {
        return Ok(None);
    };
    let mut data = Vec::new();
    let bytes_per_row = repack_subrect_into_scratch(width, rgba, rect, &mut data)?;
    Ok(Some(PackedDamageUpload {
        rect,
        bytes_per_row,
        data,
    }))
}

/// Repack `rect` from `rgba` into a reusable `scratch` buffer aligned to 256-byte rows.
pub fn repack_subrect_into_scratch(
    width: u32,
    rgba: &[u8],
    rect: DamageRect,
    scratch: &mut Vec<u8>,
) -> Result<u32, ShellError> {
    let src_stride = usize::try_from(width)
        .map_err(|_| ShellError::Present("width overflow".to_owned()))?
        .saturating_mul(4);
    let copy_row_bytes = rect.width.saturating_mul(4);
    let aligned_stride = align_bytes_per_row(copy_row_bytes);
    let aligned_stride_usize = usize::try_from(aligned_stride)
        .map_err(|_| ShellError::Present("aligned stride overflow".to_owned()))?;
    let copy_row_usize = usize::try_from(copy_row_bytes)
        .map_err(|_| ShellError::Present("copy row overflow".to_owned()))?;
    let rect_h_usize = usize::try_from(rect.height)
        .map_err(|_| ShellError::Present("height overflow".to_owned()))?;
    let rect_x_bytes = usize::try_from(rect.x)
        .map_err(|_| ShellError::Present("rect.x overflow".to_owned()))?
        .saturating_mul(4);
    let rect_y_usize =
        usize::try_from(rect.y).map_err(|_| ShellError::Present("rect.y overflow".to_owned()))?;

    let total_bytes = aligned_stride_usize
        .checked_mul(rect_h_usize)
        .ok_or_else(|| ShellError::Present("packed damage buffer size overflow".to_owned()))?;
    scratch.clear();
    scratch.resize(total_bytes, 0);
    for row in 0..rect_h_usize {
        let src_start = (rect_y_usize + row)
            .saturating_mul(src_stride)
            .saturating_add(rect_x_bytes);
        let src_end = src_start.saturating_add(copy_row_usize);
        let dst_start = row.saturating_mul(aligned_stride_usize);
        let dst_end = dst_start.saturating_add(copy_row_usize);
        scratch[dst_start..dst_end].copy_from_slice(&rgba[src_start..src_end]);
    }
    Ok(aligned_stride)
}

/// Select the preferred surface format (`is_srgb()` first, falling back to `formats[0]`).
#[must_use]
pub fn select_surface_format(formats: &[wgpu::TextureFormat]) -> Option<wgpu::TextureFormat> {
    formats
        .iter()
        .copied()
        .find(wgpu::TextureFormat::is_srgb)
        .or_else(|| formats.first().copied())
}

/// Select the preferred present mode (`AutoVsync` -> `Fifo`).
#[must_use]
pub fn select_present_mode(present_modes: &[wgpu::PresentMode]) -> wgpu::PresentMode {
    if present_modes.contains(&wgpu::PresentMode::AutoVsync) {
        wgpu::PresentMode::AutoVsync
    } else {
        wgpu::PresentMode::Fifo
    }
}

/// Select `CompositeAlphaMode::Opaque` when supported, falling back to `alpha_modes[0]`.
#[must_use]
pub fn select_alpha_mode(alpha_modes: &[wgpu::CompositeAlphaMode]) -> wgpu::CompositeAlphaMode {
    if alpha_modes.contains(&wgpu::CompositeAlphaMode::Opaque) {
        wgpu::CompositeAlphaMode::Opaque
    } else {
        alpha_modes
            .first()
            .copied()
            .unwrap_or(wgpu::CompositeAlphaMode::Auto)
    }
}
