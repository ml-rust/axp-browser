//! Bounded RGBA8 frame buffer pool and partial damage-rect blitting.

use std::collections::VecDeque;

use crate::capture::validate_canvas_budget;
use crate::error::PresentError;
use crate::surface::DamageRect;

/// Bounded reusable pool of RGBA8 frame buffers for a fixed surface geometry.
#[derive(Debug)]
pub struct FrameBufferPool {
    expected_bytes: usize,
    capacity: usize,
    in_flight: usize,
    free: VecDeque<Vec<u8>>,
}

impl FrameBufferPool {
    /// Create a pool for `width x height` RGBA8 buffers capped at `capacity` in flight.
    pub fn new(width: u32, height: u32, capacity: usize) -> Result<Self, PresentError> {
        let bytes_u64 = validate_canvas_budget(width, height)?;
        let expected_bytes =
            usize::try_from(bytes_u64).map_err(|_| PresentError::CanvasBudgetExceeded {
                width,
                height,
                bytes: bytes_u64,
                reason: "RGBA byte size overflows usize",
            })?;
        if capacity == 0 {
            return Err(PresentError::PoolExhausted);
        }
        Ok(Self {
            expected_bytes,
            capacity,
            in_flight: 0,
            free: VecDeque::with_capacity(capacity),
        })
    }

    /// Acquire a zeroed RGBA8 buffer from the pool, or fail with [`PresentError::PoolExhausted`].
    pub fn acquire(&mut self) -> Result<Vec<u8>, PresentError> {
        if self.in_flight >= self.capacity {
            return Err(PresentError::PoolExhausted);
        }
        let buf = match self.free.pop_front() {
            Some(mut reused) => {
                reused.fill(0);
                reused
            }
            None => vec![0u8; self.expected_bytes],
        };
        self.in_flight += 1;
        Ok(buf)
    }

    /// Acquire an RGBA8 buffer of `len` bytes without zeroing reused pooled memory.
    ///
    /// Intended for full-frame writers that overwrite every byte before reading.
    /// Reuses a free pooled buffer directly when `len` matches the pool size and
    /// capacity permits; otherwise allocates a fresh buffer of `len` bytes.
    #[must_use]
    pub fn acquire_unzeroed(&mut self, len: usize) -> Vec<u8> {
        if len == self.expected_bytes && self.in_flight < self.capacity {
            self.in_flight += 1;
            if let Some(reused) = self.free.pop_front() {
                return reused;
            }
        }
        vec![0u8; len]
    }

    /// Return a previously acquired buffer to the pool.
    ///
    /// Buffers with a mismatched length or returned when the free list is full are dropped.
    pub fn release(&mut self, buf: Vec<u8>) {
        self.in_flight = self.in_flight.saturating_sub(1);
        if buf.len() == self.expected_bytes && self.free.len() < self.capacity {
            self.free.push_back(buf);
        }
    }

    /// Number of buffers currently checked out from the pool.
    #[must_use]
    pub const fn in_flight(&self) -> usize {
        self.in_flight
    }

    /// Number of idle buffers currently cached in the free list.
    #[must_use]
    pub fn free_count(&self) -> usize {
        self.free.len()
    }

    /// Maximum number of concurrent in-flight buffers allowed by this pool.
    #[must_use]
    pub const fn capacity(&self) -> usize {
        self.capacity
    }
}

/// Copy only the pixels inside `damage` (clamped to `dst_w x dst_h`) from `src` into `dst`.
///
/// Returns the number of pixels copied.
pub fn blit_damage_rgba(
    dst_w: u32,
    dst_h: u32,
    dst: &mut [u8],
    src: &[u8],
    damage: DamageRect,
) -> Result<usize, PresentError> {
    let bytes_u64 = validate_canvas_budget(dst_w, dst_h)?;
    let expected = usize::try_from(bytes_u64).map_err(|_| PresentError::CanvasBudgetExceeded {
        width: dst_w,
        height: dst_h,
        bytes: bytes_u64,
        reason: "RGBA byte size overflows usize",
    })?;
    if dst.len() != expected {
        return Err(PresentError::InvalidBufferSize {
            expected,
            actual: dst.len(),
        });
    }
    if src.len() != expected {
        return Err(PresentError::InvalidBufferSize {
            expected,
            actual: src.len(),
        });
    }

    let x0 = damage.x.min(dst_w);
    let y0 = damage.y.min(dst_h);
    let x1 = damage.x.saturating_add(damage.width).min(dst_w);
    let y1 = damage.y.saturating_add(damage.height).min(dst_h);
    if x0 >= x1 || y0 >= y1 {
        return Ok(0);
    }

    let stride = (dst_w as usize).saturating_mul(4);
    let col_start = (x0 as usize).saturating_mul(4);
    let col_end = (x1 as usize).saturating_mul(4);
    let span_pixels = (x1 - x0) as usize;
    let mut copied = 0usize;

    for y in y0..y1 {
        let row_start = (y as usize).saturating_mul(stride);
        let start = row_start.saturating_add(col_start);
        let end = row_start.saturating_add(col_end);
        if let (Some(dst_span), Some(src_span)) = (dst.get_mut(start..end), src.get(start..end)) {
            dst_span.copy_from_slice(src_span);
            copied = copied.saturating_add(span_pixels);
        }
    }
    Ok(copied)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pool_reuses_buffers_and_enforces_capacity() -> Result<(), PresentError> {
        let mut pool = FrameBufferPool::new(4, 2, 2)?;
        assert_eq!(pool.capacity(), 2);
        assert_eq!(pool.in_flight(), 0);
        assert_eq!(pool.free_count(), 0);

        let mut b1 = pool.acquire()?;
        assert_eq!(b1.len(), 4 * 2 * 4);
        b1[0] = 0xAA;
        let b2 = pool.acquire()?;
        assert_eq!(pool.in_flight(), 2);
        assert_eq!(pool.acquire(), Err(PresentError::PoolExhausted));

        pool.release(b1);
        assert_eq!(pool.in_flight(), 1);
        assert_eq!(pool.free_count(), 1);

        let reused = pool.acquire()?;
        assert!(reused.iter().all(|&byte| byte == 0));
        assert_eq!(pool.in_flight(), 2);
        assert_eq!(pool.free_count(), 0);

        // Wrong-sized buffer decrements in_flight without polluting free list.
        pool.release(vec![0u8; 4]);
        pool.release(b2);
        assert_eq!(pool.in_flight(), 0);
        assert_eq!(pool.free_count(), 1);
        pool.release(reused);
        assert_eq!(pool.free_count(), 2);
        Ok(())
    }

    #[test]
    fn acquire_unzeroed_skips_zeroing_on_reuse() -> Result<(), PresentError> {
        let mut pool = FrameBufferPool::new(4, 2, 1)?;
        let len = 4 * 2 * 4;
        let mut buf = pool.acquire_unzeroed(len);
        assert_eq!(buf.len(), len);
        assert_eq!(pool.in_flight(), 1);
        buf[0] = 0x7E;
        pool.release(buf);
        assert_eq!(pool.free_count(), 1);

        let reused = pool.acquire_unzeroed(len);
        assert_eq!(reused[0], 0x7E);
        assert_eq!(pool.in_flight(), 1);

        let overflow = pool.acquire_unzeroed(len);
        assert_eq!(overflow.len(), len);
        assert_eq!(pool.in_flight(), 1);

        let mismatched = pool.acquire_unzeroed(len + 4);
        assert_eq!(mismatched.len(), len + 4);
        Ok(())
    }

    #[test]
    fn pool_rejects_zero_capacity_and_invalid_dimensions() {
        assert_eq!(
            FrameBufferPool::new(4, 4, 0).err(),
            Some(PresentError::PoolExhausted)
        );
        assert!(matches!(
            FrameBufferPool::new(0, 4, 1),
            Err(PresentError::CanvasBudgetExceeded { .. })
        ));
    }

    #[test]
    fn blit_damage_copies_only_dirty_span() -> Result<(), PresentError> {
        let mut dst = vec![0x11u8; 4 * 4 * 4];
        let src = vec![0xEEu8; 4 * 4 * 4];
        let copied = blit_damage_rgba(
            4,
            4,
            &mut dst,
            &src,
            DamageRect {
                x: 1,
                y: 1,
                width: 2,
                height: 2,
            },
        )?;
        assert_eq!(copied, 4);

        for y in 0..4u32 {
            for x in 0..4u32 {
                let offset = ((y * 4 + x) * 4) as usize;
                let expected = if (1..3).contains(&x) && (1..3).contains(&y) {
                    0xEE
                } else {
                    0x11
                };
                assert_eq!(&dst[offset..offset + 4], &[expected; 4]);
            }
        }
        Ok(())
    }

    #[test]
    fn blit_damage_clamps_out_of_bounds_and_checks_sizes() -> Result<(), PresentError> {
        let mut dst = vec![0u8; 2 * 2 * 4];
        let src = vec![9u8; 2 * 2 * 4];
        let copied = blit_damage_rgba(
            2,
            2,
            &mut dst,
            &src,
            DamageRect {
                x: 1,
                y: 1,
                width: 10,
                height: 10,
            },
        )?;
        assert_eq!(copied, 1);

        let err = blit_damage_rgba(
            2,
            2,
            &mut dst[..4],
            &src,
            DamageRect {
                x: 0,
                y: 0,
                width: 2,
                height: 2,
            },
        );
        assert!(matches!(err, Err(PresentError::InvalidBufferSize { .. })));
        Ok(())
    }
}
