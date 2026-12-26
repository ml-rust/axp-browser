//! Pure-Rust image header probing, bounded RGBA decoding, and LRU decode cache.

use std::collections::{HashMap, VecDeque};
use std::io::Cursor;
use std::sync::Arc;

use image::{ImageReader, Limits};
use vello_cpu::peniko::ImageAlphaType;
use vello_cpu::{PixelMetadata, Pixmap};

use crate::error::CoreEngineError;

/// Maximum permitted image width or height in pixels.
pub const MAX_IMAGE_DIM: u32 = 4_096;

/// Default byte budget for [`DecodedImageCache`] (32 MiB).
pub const DEFAULT_IMAGE_CACHE_BYTES: usize = 32 * 1024 * 1024;

const MAX_IMAGE_ALLOC_BYTES: u64 = 64 * 1024 * 1024;

/// Pixel dimensions read from an encoded image header without decoding pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImageDimensions {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
}

/// Decoded RGBA8 pixel buffer with verified dimensions and cached `vello_cpu` pixmap.
#[derive(Clone)]
pub struct DecodedImage {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// Packed RGBA8 pixel bytes (`width * height * 4`).
    pub rgba: Vec<u8>,
    /// Pre-built `vello_cpu` pixmap reused across frames without per-frame RGBA copies.
    pixmap: Option<Arc<Pixmap>>,
}

impl DecodedImage {
    /// Return a shared handle to the cached `vello_cpu` pixmap built at decode time.
    pub(crate) fn cached_pixmap(&self) -> Option<Arc<Pixmap>> {
        self.pixmap.as_ref().map(Arc::clone)
    }
}

impl std::fmt::Debug for DecodedImage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DecodedImage")
            .field("width", &self.width)
            .field("height", &self.height)
            .field("rgba_len", &self.rgba.len())
            .field("has_pixmap", &self.pixmap.is_some())
            .finish()
    }
}

impl PartialEq for DecodedImage {
    fn eq(&self, other: &Self) -> bool {
        self.width == other.width && self.height == other.height && self.rgba == other.rgba
    }
}

impl Eq for DecodedImage {}

/// Probe image dimensions from header bytes only, rejecting zero or oversized dimensions.
pub fn probe_image_dimensions(bytes: &[u8]) -> Result<ImageDimensions, CoreEngineError> {
    let reader = bounded_image_reader(bytes)?;
    let (width, height) = reader
        .into_dimensions()
        .map_err(|err| CoreEngineError::Image(format!("dimension probe failed: {err}")))?;
    check_dimensions(width, height)?;
    Ok(ImageDimensions { width, height })
}

/// Probe dimensions first, then decode PNG/JPEG/GIF/WebP bytes into a verified RGBA8 buffer.
pub fn decode_image_rgba(bytes: &[u8]) -> Result<DecodedImage, CoreEngineError> {
    let dims = probe_image_dimensions(bytes)?;
    let expected_len = expected_rgba_len(dims.width, dims.height)?;

    let reader = bounded_image_reader(bytes)?;
    let dynamic = reader
        .decode()
        .map_err(|err| CoreEngineError::Image(format!("image decode failed: {err}")))?;
    let rgba_img = dynamic.into_rgba8();
    let width = rgba_img.width();
    let height = rgba_img.height();
    if width != dims.width || height != dims.height {
        return Err(CoreEngineError::Image(format!(
            "decoded dimensions {width}x{height} differ from header {}x{}",
            dims.width, dims.height
        )));
    }
    let rgba = rgba_img.into_raw();
    if rgba.len() != expected_len {
        return Err(CoreEngineError::Image(format!(
            "decoded RGBA length {} does not match expected {expected_len}",
            rgba.len()
        )));
    }

    let pixmap = build_cached_pixmap(width, height, &rgba);
    Ok(DecodedImage {
        width,
        height,
        rgba,
        pixmap,
    })
}

fn build_cached_pixmap(width: u32, height: u32, rgba: &[u8]) -> Option<Arc<Pixmap>> {
    let (Ok(w_u16), Ok(h_u16)) = (u16::try_from(width), u16::try_from(height)) else {
        return None;
    };
    let expected_len = usize::from(w_u16)
        .checked_mul(usize::from(h_u16))
        .and_then(|n| n.checked_mul(4))?;
    if rgba.len() != expected_len {
        return None;
    }
    let pixmap = Pixmap::from_parts(
        rgba.to_vec(),
        w_u16,
        h_u16,
        PixelMetadata::new(ImageAlphaType::Alpha, true),
    );
    Some(Arc::new(pixmap))
}

fn bounded_image_reader(bytes: &[u8]) -> Result<ImageReader<Cursor<&[u8]>>, CoreEngineError> {
    if bytes.is_empty() {
        return Err(CoreEngineError::Image("empty image bytes".to_owned()));
    }
    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|err| CoreEngineError::Image(format!("format guess failed: {err}")))?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_IMAGE_DIM);
    limits.max_image_height = Some(MAX_IMAGE_DIM);
    limits.max_alloc = Some(MAX_IMAGE_ALLOC_BYTES);
    reader.limits(limits);
    Ok(reader)
}

struct CacheEntry {
    image: Arc<DecodedImage>,
    byte_len: usize,
    last_used: u64,
}

/// Byte-bounded least-recently-used cache of decoded RGBA8 images.
pub struct DecodedImageCache {
    max_bytes: usize,
    used_bytes: usize,
    clock: u64,
    entries: HashMap<String, CacheEntry>,
    order: VecDeque<(u64, String)>,
}

impl Default for DecodedImageCache {
    fn default() -> Self {
        Self::new(DEFAULT_IMAGE_CACHE_BYTES)
    }
}

impl DecodedImageCache {
    /// Create a cache capped at `max_bytes` of decoded RGBA pixel data.
    pub fn new(max_bytes: usize) -> Self {
        Self {
            max_bytes,
            used_bytes: 0,
            clock: 0,
            entries: HashMap::new(),
            order: VecDeque::new(),
        }
    }

    /// Return a cached image for `key`, or decode `bytes` and insert under the byte cap.
    ///
    /// Rejects single images larger than `max_bytes` without evicting existing entries.
    pub fn insert_or_decode(
        &mut self,
        key: impl Into<String>,
        bytes: &[u8],
    ) -> Result<Arc<DecodedImage>, CoreEngineError> {
        let key = key.into();
        if let Some(hit) = self.get(&key) {
            return Ok(hit);
        }

        let decoded = decode_image_rgba(bytes)?;
        let byte_len = decoded.rgba.len();
        if byte_len > self.max_bytes {
            return Err(CoreEngineError::Image(format!(
                "decoded image ({byte_len} bytes) exceeds cache budget ({} bytes)",
                self.max_bytes
            )));
        }

        self.evict_for(byte_len);
        let arc = Arc::new(decoded);
        let seq = self.next_seq();
        self.used_bytes = self.used_bytes.saturating_add(byte_len);
        self.entries.insert(
            key.clone(),
            CacheEntry {
                image: Arc::clone(&arc),
                byte_len,
                last_used: seq,
            },
        );
        self.order.push_back((seq, key));
        self.compact_order_if_needed();
        Ok(arc)
    }

    /// Look up `key` without updating LRU recency.
    #[must_use]
    pub fn peek(&self, key: &str) -> Option<Arc<DecodedImage>> {
        self.entries.get(key).map(|entry| Arc::clone(&entry.image))
    }

    /// Look up `src` resolved against `base_url` without updating LRU recency,
    /// falling back to raw `src`.
    #[must_use]
    pub fn peek_resolved(&self, base_url: Option<&str>, src: &str) -> Option<Arc<DecodedImage>> {
        let trimmed = src.trim();
        if let Some(base) = base_url
            && let Ok(parsed_base) = url::Url::parse(base)
            && let Ok(resolved) = parsed_base.join(trimmed)
            && let Some(img) = self.peek(resolved.as_str())
        {
            return Some(img);
        }
        self.peek(trimmed).or_else(|| self.peek(src))
    }

    /// Look up `key` and mark it as most recently used.
    pub fn get(&mut self, key: &str) -> Option<Arc<DecodedImage>> {
        let seq = self.next_seq();
        let image = {
            let entry = self.entries.get_mut(key)?;
            entry.last_used = seq;
            Arc::clone(&entry.image)
        };
        self.order.push_back((seq, key.to_owned()));
        self.compact_order_if_needed();
        Some(image)
    }

    /// Drop every cached image and reset `used_bytes` to zero.
    pub fn evict_all(&mut self) {
        self.entries.clear();
        self.order.clear();
        self.used_bytes = 0;
    }

    /// Number of decoded images currently cached.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Returns `true` when the cache holds no entries.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Current total RGBA bytes retained by the cache.
    pub fn used_bytes(&self) -> usize {
        self.used_bytes
    }

    /// Configured maximum RGBA byte budget.
    pub fn max_bytes(&self) -> usize {
        self.max_bytes
    }

    fn next_seq(&mut self) -> u64 {
        self.clock = self.clock.wrapping_add(1);
        self.clock
    }

    fn evict_for(&mut self, needed: usize) {
        while self.used_bytes.saturating_add(needed) > self.max_bytes {
            let Some((seq, key)) = self.order.pop_front() else {
                break;
            };
            let is_live = self
                .entries
                .get(&key)
                .is_some_and(|entry| entry.last_used == seq);
            if is_live && let Some(removed) = self.entries.remove(&key) {
                self.used_bytes = self.used_bytes.saturating_sub(removed.byte_len);
            }
        }
    }

    fn compact_order_if_needed(&mut self) {
        let threshold = self.entries.len().saturating_mul(4).saturating_add(64);
        if self.order.len() <= threshold {
            return;
        }
        let entries = &self.entries;
        self.order.retain(|(seq, key)| {
            entries
                .get(key)
                .is_some_and(|entry| entry.last_used == *seq)
        });
    }
}

fn check_dimensions(width: u32, height: u32) -> Result<(), CoreEngineError> {
    if width == 0 || height == 0 {
        return Err(CoreEngineError::Image(format!(
            "image dimension is zero ({width}x{height})"
        )));
    }
    if width > MAX_IMAGE_DIM || height > MAX_IMAGE_DIM {
        return Err(CoreEngineError::Image(format!(
            "image dimension {width}x{height} exceeds MAX_IMAGE_DIM ({MAX_IMAGE_DIM})"
        )));
    }
    Ok(())
}

fn expected_rgba_len(width: u32, height: u32) -> Result<usize, CoreEngineError> {
    (width as usize)
        .checked_mul(height as usize)
        .and_then(|pixels| pixels.checked_mul(4))
        .ok_or_else(|| CoreEngineError::Image("image RGBA buffer size overflow".to_owned()))
}
