//! Single-slab sealed `memfd` shared font map for Linux renderer processes.

#![allow(unsafe_code)]

use std::fs::File;
use std::io::{self, Write};
use std::mem::MaybeUninit;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::ptr;
use std::slice;

/// Maximum total size of a shared font slab in bytes (64 MiB).
pub const MAX_FONT_SLAB_BYTES: usize = 64 * 1024 * 1024;

/// Maximum number of font entries stored in a single shared font slab.
pub const MAX_FONT_SLAB_ENTRIES: usize = 512;

const SLAB_MAGIC: [u8; 8] = *b"AXPFONT1";
const SLAB_HEADER_BYTES: usize = 12; // 8-byte magic + 4-byte LE entry count
const ENTRY_FIXED_BYTES: usize = 2 + 2 + 1 + 8 + 8; // family_len + weight + italic + offset + len
const REQUIRED_SEALS: libc::c_int =
    libc::F_SEAL_SHRINK | libc::F_SEAL_GROW | libc::F_SEAL_WRITE | libc::F_SEAL_SEAL;

/// Metadata record describing one font stored inside a [`SharedFontSlab`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SharedFontEntry {
    /// CSS font family name.
    pub family: String,
    /// Numeric font weight (for example `400` or `700`).
    pub weight: u16,
    /// Whether the face is italic.
    pub italic: bool,
    /// Absolute byte offset of the raw font bytes inside the slab.
    pub offset: u64,
    /// Length in bytes of the raw font payload.
    pub len: u64,
}

struct PendingFont {
    family: String,
    weight: u16,
    italic: bool,
    bytes: Vec<u8>,
}

/// Builder that packs multiple font payloads into one sealed Linux `memfd`.
#[derive(Default)]
pub struct SharedFontSlabBuilder {
    pending: Vec<PendingFont>,
    header_bytes: usize,
    payload_bytes: usize,
}

impl SharedFontSlabBuilder {
    /// Create an empty font slab builder.
    pub fn new() -> Self {
        Self {
            pending: Vec::new(),
            header_bytes: SLAB_HEADER_BYTES,
            payload_bytes: 0,
        }
    }

    /// Add one font face to the slab after enforcing entry and byte limits.
    pub fn add_font(
        &mut self,
        family: impl Into<String>,
        weight: u16,
        italic: bool,
        bytes: &[u8],
    ) -> io::Result<()> {
        let family = family.into();
        if family.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "font family name must be non-empty",
            ));
        }
        if family.len() > u16::MAX as usize {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "font family name exceeds u16 length cap",
            ));
        }
        if bytes.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "font bytes must be non-empty",
            ));
        }
        if self.pending.len() >= MAX_FONT_SLAB_ENTRIES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "font slab entry count exceeds MAX_FONT_SLAB_ENTRIES",
            ));
        }

        let entry_hdr = ENTRY_FIXED_BYTES
            .checked_add(family.len())
            .ok_or_else(|| invalid_input("font slab header size overflow"))?;
        let new_header = self
            .header_bytes
            .checked_add(entry_hdr)
            .ok_or_else(|| invalid_input("font slab header size overflow"))?;
        let new_payload = self
            .payload_bytes
            .checked_add(bytes.len())
            .ok_or_else(|| invalid_input("font slab payload size overflow"))?;
        let total = new_header
            .checked_add(new_payload)
            .ok_or_else(|| invalid_input("font slab total size overflow"))?;
        if total > MAX_FONT_SLAB_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "font slab exceeds MAX_FONT_SLAB_BYTES",
            ));
        }

        self.header_bytes = new_header;
        self.payload_bytes = new_payload;
        self.pending.push(PendingFont {
            family,
            weight,
            italic,
            bytes: bytes.to_vec(),
        });
        Ok(())
    }

    /// Pack all queued fonts into one `memfd`, seal it immutably, and return its descriptor.
    pub fn seal_to_memfd(self) -> io::Result<OwnedFd> {
        let total_bytes = self
            .header_bytes
            .checked_add(self.payload_bytes)
            .ok_or_else(|| invalid_input("font slab total size overflow"))?;
        if total_bytes <= SLAB_HEADER_BYTES || total_bytes > MAX_FONT_SLAB_BYTES {
            return Err(invalid_input(
                "font slab must contain at least one font and fit within MAX_FONT_SLAB_BYTES",
            ));
        }

        let buf = encode_slab(&self.pending, self.header_bytes, total_bytes)?;
        let raw_fd = create_sealable_memfd()?;
        // SAFETY: `raw_fd` was just returned by a successful `memfd_create` call and is
        // uniquely owned here.
        let mut file = unsafe { File::from_raw_fd(raw_fd) };
        file.write_all(&buf)?;
        file.flush()?;
        let fd: OwnedFd = file.into();
        apply_immutable_seals(&fd)?;
        Ok(fd)
    }
}

struct MappedRegion {
    ptr: *mut libc::c_void,
    len: usize,
}

impl MappedRegion {
    fn as_slice(&self) -> &[u8] {
        // SAFETY: `ptr` was returned by a successful `mmap` of length `len` with `PROT_READ`
        // backed by a sealed immutable `memfd`. It stays mapped for the lifetime of `self`.
        unsafe { slice::from_raw_parts(self.ptr.cast::<u8>(), self.len) }
    }
}

impl Drop for MappedRegion {
    fn drop(&mut self) {
        // SAFETY: `self.ptr` and `self.len` come from a successful `mmap` call in
        // `SharedFontSlab::from_fd` and are unmapped exactly once here.
        unsafe {
            let _ = libc::munmap(self.ptr, self.len);
        }
    }
}

// SAFETY: `MappedRegion` is an immutable `PROT_READ | MAP_PRIVATE` mapping backed by a
// sealed `memfd` (`F_SEAL_SHRINK | F_SEAL_GROW | F_SEAL_WRITE | F_SEAL_SEAL`). It has no
// interior mutability and is safe to send or share across threads.
unsafe impl Send for MappedRegion {}
// SAFETY: See `Send` impl above; only shared read-only slices are exposed.
unsafe impl Sync for MappedRegion {}

/// Read-only memory-mapped view over a single sealed font slab `memfd`.
pub struct SharedFontSlab {
    region: MappedRegion,
    entries: Vec<SharedFontEntry>,
}

impl SharedFontSlab {
    /// Validate seals and size on `fd`, map it read-only, and parse its binary font index.
    pub fn from_fd(fd: OwnedFd) -> io::Result<Self> {
        verify_immutable_seals(&fd)?;
        let total_len = checked_slab_len(&fd)?;

        // SAFETY: `fd` is a valid sealed `memfd` of verified size `total_len > 0`.
        let ptr = unsafe {
            libc::mmap(
                ptr::null_mut(),
                total_len,
                libc::PROT_READ,
                libc::MAP_PRIVATE,
                fd.as_raw_fd(),
                0,
            )
        };
        if ptr == libc::MAP_FAILED {
            return Err(io::Error::last_os_error());
        }

        let region = MappedRegion {
            ptr,
            len: total_len,
        };
        let entries = parse_slab_index(region.as_slice())?;
        Ok(Self { region, entries })
    }

    /// Return the parsed metadata table for all fonts in the slab.
    pub fn entries(&self) -> &[SharedFontEntry] {
        &self.entries
    }

    /// Return raw font bytes for the entry at `index`, if present.
    pub fn font_bytes(&self, index: usize) -> Option<&[u8]> {
        let entry = self.entries.get(index)?;
        let start = usize::try_from(entry.offset).ok()?;
        let len = usize::try_from(entry.len).ok()?;
        let end = start.checked_add(len)?;
        self.region.as_slice().get(start..end)
    }

    /// Find the first font matching `family` (ASCII case-insensitive), `weight`, and `italic`.
    pub fn find_font(&self, family: &str, weight: u16, italic: bool) -> Option<&[u8]> {
        let idx = self.entries.iter().position(|entry| {
            entry.family.eq_ignore_ascii_case(family)
                && entry.weight == weight
                && entry.italic == italic
        })?;
        self.font_bytes(idx)
    }

    /// Total mapped size of the slab in bytes.
    pub fn len_bytes(&self) -> usize {
        self.region.len
    }
}

fn encode_slab(
    pending: &[PendingFont],
    header_bytes: usize,
    total_bytes: usize,
) -> io::Result<Vec<u8>> {
    let mut buf = Vec::with_capacity(total_bytes);
    buf.extend_from_slice(&SLAB_MAGIC);
    let count = u32::try_from(pending.len())
        .map_err(|_| invalid_input("font slab entry count exceeds u32"))?;
    buf.extend_from_slice(&count.to_le_bytes());

    let mut cursor = header_bytes as u64;
    for font in pending {
        let fam_bytes = font.family.as_bytes();
        let fam_len = u16::try_from(fam_bytes.len())
            .map_err(|_| invalid_input("font family length exceeds u16"))?;
        let font_len = font.bytes.len() as u64;

        buf.extend_from_slice(&fam_len.to_le_bytes());
        buf.extend_from_slice(fam_bytes);
        buf.extend_from_slice(&font.weight.to_le_bytes());
        buf.push(u8::from(font.italic));
        buf.extend_from_slice(&cursor.to_le_bytes());
        buf.extend_from_slice(&font_len.to_le_bytes());

        cursor = cursor
            .checked_add(font_len)
            .ok_or_else(|| invalid_input("font slab offset overflow"))?;
    }

    for font in pending {
        buf.extend_from_slice(&font.bytes);
    }

    if buf.len() != total_bytes {
        return Err(invalid_input("font slab encoded length mismatch"));
    }
    Ok(buf)
}

fn parse_slab_index(data: &[u8]) -> io::Result<Vec<SharedFontEntry>> {
    if data.len() <= SLAB_HEADER_BYTES {
        return Err(invalid_data("font slab shorter than header"));
    }
    if data[..8] != SLAB_MAGIC {
        return Err(invalid_data("font slab magic mismatch"));
    }

    let count_bytes = [data[8], data[9], data[10], data[11]];
    let count = u32::from_le_bytes(count_bytes) as usize;
    if count == 0 || count > MAX_FONT_SLAB_ENTRIES {
        return Err(invalid_data("font slab entry count out of range"));
    }

    let mut pos = SLAB_HEADER_BYTES;
    let mut entries = Vec::with_capacity(count);
    for _ in 0..count {
        let entry = read_entry(data, &mut pos)?;
        entries.push(entry);
    }

    let header_end = pos as u64;
    let total_len = data.len() as u64;
    let mut spans = Vec::with_capacity(entries.len());
    for entry in &entries {
        if entry.family.is_empty() || entry.len == 0 {
            return Err(invalid_data("font slab entry has empty family or length"));
        }
        if entry.offset < header_end {
            return Err(invalid_data("font slab entry overlaps index header"));
        }
        let end = entry
            .offset
            .checked_add(entry.len)
            .ok_or_else(|| invalid_data("font slab entry offset overflow"))?;
        if end > total_len {
            return Err(invalid_data("font slab entry extends past end of slab"));
        }
        spans.push((entry.offset, end));
    }

    spans.sort_unstable();
    for pair in spans.windows(2) {
        if pair[0].1 > pair[1].0 {
            return Err(invalid_data(
                "font slab entries have overlapping byte ranges",
            ));
        }
    }

    Ok(entries)
}

fn read_entry(data: &[u8], pos: &mut usize) -> io::Result<SharedFontEntry> {
    let fam_len = u16::from_le_bytes(read_array::<2>(data, pos)?) as usize;
    let fam_bytes = read_slice(data, pos, fam_len)?;
    let family = std::str::from_utf8(fam_bytes)
        .map_err(|_| invalid_data("font slab family is not valid UTF-8"))?
        .to_owned();
    let weight = u16::from_le_bytes(read_array::<2>(data, pos)?);
    let italic_byte = read_array::<1>(data, pos)?[0];
    let italic = match italic_byte {
        0 => false,
        1 => true,
        _ => return Err(invalid_data("font slab italic flag must be 0 or 1")),
    };
    let offset = u64::from_le_bytes(read_array::<8>(data, pos)?);
    let len = u64::from_le_bytes(read_array::<8>(data, pos)?);
    Ok(SharedFontEntry {
        family,
        weight,
        italic,
        offset,
        len,
    })
}

fn read_slice<'a>(data: &'a [u8], pos: &mut usize, len: usize) -> io::Result<&'a [u8]> {
    let end = pos
        .checked_add(len)
        .ok_or_else(|| invalid_data("font slab index offset overflow"))?;
    let slice = data
        .get(*pos..end)
        .ok_or_else(|| invalid_data("font slab index truncated"))?;
    *pos = end;
    Ok(slice)
}

fn read_array<const N: usize>(data: &[u8], pos: &mut usize) -> io::Result<[u8; N]> {
    let slice = read_slice(data, pos, N)?;
    let mut out = [0u8; N];
    out.copy_from_slice(slice);
    Ok(out)
}

fn create_sealable_memfd() -> io::Result<libc::c_int> {
    // SAFETY: `c"axp-font-slab"` is a valid NUL-terminated static string literal.
    let raw_fd = unsafe {
        libc::memfd_create(
            c"axp-font-slab".as_ptr(),
            libc::MFD_CLOEXEC | libc::MFD_ALLOW_SEALING,
        )
    };
    if raw_fd < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(raw_fd)
}

fn apply_immutable_seals(fd: &OwnedFd) -> io::Result<()> {
    // SAFETY: `fd` is a valid live `memfd` created with `MFD_ALLOW_SEALING`.
    let rc = unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_ADD_SEALS, REQUIRED_SEALS) };
    if rc < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn verify_immutable_seals(fd: &OwnedFd) -> io::Result<()> {
    // SAFETY: `fd` is a live descriptor borrowed from `OwnedFd`.
    let seals = unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_GET_SEALS) };
    if seals < 0 {
        return Err(io::Error::last_os_error());
    }
    if (seals & REQUIRED_SEALS) != REQUIRED_SEALS {
        return Err(invalid_data(
            "font slab memfd is missing required immutable seals",
        ));
    }
    Ok(())
}

fn checked_slab_len(fd: &OwnedFd) -> io::Result<usize> {
    let mut stat = MaybeUninit::<libc::stat>::uninit();
    // SAFETY: `fd` is a live descriptor and `stat` points to writable stack storage.
    let rc = unsafe { libc::fstat(fd.as_raw_fd(), stat.as_mut_ptr()) };
    if rc < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `fstat` succeeded and initialized `stat`.
    let stat = unsafe { stat.assume_init() };
    if (stat.st_mode & libc::S_IFMT) != libc::S_IFREG {
        return Err(invalid_data("font slab fd must be a regular file"));
    }
    if stat.st_size <= SLAB_HEADER_BYTES as libc::off_t {
        return Err(invalid_data("font slab size must exceed header length"));
    }
    let len = usize::try_from(stat.st_size)
        .map_err(|_| invalid_data("font slab size overflows usize"))?;
    if len > MAX_FONT_SLAB_BYTES {
        return Err(invalid_data("font slab exceeds MAX_FONT_SLAB_BYTES"));
    }
    Ok(len)
}

fn invalid_input(msg: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, msg)
}

fn invalid_data(msg: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_raw_slab(entries: &[(&str, u64, u64)], payload_len: usize) -> Vec<u8> {
        let mut buf = Vec::new();
        buf.extend_from_slice(&SLAB_MAGIC);
        buf.extend_from_slice(&(entries.len() as u32).to_le_bytes());
        for &(family, offset, len) in entries {
            buf.extend_from_slice(&(family.len() as u16).to_le_bytes());
            buf.extend_from_slice(family.as_bytes());
            buf.extend_from_slice(&400u16.to_le_bytes());
            buf.push(0);
            buf.extend_from_slice(&offset.to_le_bytes());
            buf.extend_from_slice(&len.to_le_bytes());
        }
        buf.resize(buf.len() + payload_len, 0xAB);
        buf
    }

    #[test]
    fn parse_slab_index_rejects_overlapping_font_ranges() {
        let header_size = SLAB_HEADER_BYTES + 2 * (ENTRY_FIXED_BYTES + 1);
        let base = header_size as u64;

        // Adjacent non-overlapping entries succeed.
        let valid = build_raw_slab(&[("A", base, 10), ("B", base + 10, 10)], 20);
        assert_eq!(parse_slab_index(&valid).expect("adjacent valid").len(), 2);

        // Partial overlap is rejected.
        let overlap = build_raw_slab(&[("A", base, 12), ("B", base + 10, 10)], 20);
        let err = parse_slab_index(&overlap).expect_err("overlap must fail");
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);

        // Out-of-order overlap is rejected.
        let unordered = build_raw_slab(&[("A", base + 8, 10), ("B", base, 10)], 20);
        let err = parse_slab_index(&unordered).expect_err("unordered overlap must fail");
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    }
}
