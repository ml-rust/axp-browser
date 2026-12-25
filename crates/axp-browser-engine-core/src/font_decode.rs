//! Webfont container decoding (`SFNT` pass-through, `WOFF1` zlib, `WOFF2` header + Brotli).

use std::io::Read;

use flate2::read::ZlibDecoder;
use skrifa::FontRef;
use thiserror::Error;

/// Maximum permitted compressed input size (16 MiB).
const MAX_INPUT_BYTES: usize = 16 * 1024 * 1024;
/// Maximum permitted decompressed font output size (16 MiB).
const MAX_DECODED_BYTES: usize = 16 * 1024 * 1024;
/// Maximum number of tables accepted in a WOFF1/WOFF2 header.
const MAX_TABLES: usize = 256;
/// Fixed WOFF1 header size in bytes.
const WOFF1_HEADER_LEN: usize = 44;
/// Fixed WOFF1 table directory entry size in bytes.
const WOFF1_DIR_ENTRY_LEN: usize = 20;
/// Fixed WOFF2 header size in bytes.
const WOFF2_HEADER_LEN: usize = 48;
/// SFNT offset table size in bytes.
const SFNT_HEADER_LEN: usize = 12;
/// SFNT table record size in bytes.
const SFNT_RECORD_LEN: usize = 16;

/// Known table tags for WOFF2 directory decoding (RFC / W3C WOFF2 Table 1).
const WOFF2_KNOWN_TAGS: usize = 63;

/// Errors returned by [`decode_web_font`].
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum FontDecodeError {
    /// Input buffer is empty.
    #[error("web font payload is empty")]
    Empty,
    /// Input or decompressed output exceeded the bounded 16 MiB limit.
    #[error("web font payload exceeds maximum allowed size")]
    TooLarge,
    /// Input does not match SFNT, WOFF1, or WOFF2 signatures.
    #[error("unrecognized web font format signature")]
    UnknownFormat,
    /// Header fields are truncated, inconsistent, or out of bounds.
    #[error("malformed web font header: {0}")]
    MalformedHeader(&'static str),
    /// A table directory entry is truncated, inconsistent, or out of bounds.
    #[error("malformed web font table: {0}")]
    MalformedTable(&'static str),
    /// Zlib or Brotli decompression failed.
    #[error("web font decompression failed: {0}")]
    DecompressFailed(String),
    /// Decoded bytes are not a valid SFNT font according to `skrifa::FontRef`.
    #[error("decoded web font is not a valid SFNT font")]
    InvalidSfnt,
    /// WOFF2 header and Brotli stream were validated, but transformed table reconstruction is unsupported.
    #[error("WOFF2 transformed table reconstruction is not supported: {0}")]
    UnsupportedWoff2(&'static str),
}

/// Decode a webfont buffer into validated raw SFNT (`TTF`/`OTF`) bytes.
///
/// Supports:
/// - Raw SFNT pass-through (`\x00\x01\x00\x00`, `OTTO`, `true`, `typ1`)
/// - WOFF1 (`wOFF`) with zlib table decompression and 4-byte-aligned SFNT reconstruction
/// - WOFF2 (`wOF2`) header and Brotli stream validation (bounded to 16 MiB)
pub fn decode_web_font(bytes: &[u8]) -> Result<Vec<u8>, FontDecodeError> {
    if bytes.is_empty() {
        return Err(FontDecodeError::Empty);
    }
    if bytes.len() > MAX_INPUT_BYTES {
        return Err(FontDecodeError::TooLarge);
    }
    let Some(magic) = bytes.get(..4) else {
        return Err(FontDecodeError::UnknownFormat);
    };
    match magic {
        b"\x00\x01\x00\x00" | b"OTTO" | b"true" | b"typ1" => decode_sfnt(bytes),
        b"wOFF" => decode_woff1(bytes),
        b"wOF2" => decode_woff2(bytes),
        _ => Err(FontDecodeError::UnknownFormat),
    }
}

fn decode_sfnt(bytes: &[u8]) -> Result<Vec<u8>, FontDecodeError> {
    FontRef::new(bytes).map_err(|_| FontDecodeError::InvalidSfnt)?;
    Ok(bytes.to_vec())
}

struct Woff1TableEntry {
    tag: [u8; 4],
    offset: usize,
    comp_len: usize,
    orig_len: usize,
    orig_checksum: u32,
}

fn read_u16_be(bytes: &[u8], offset: usize) -> Result<u16, FontDecodeError> {
    let slice = bytes
        .get(offset..offset + 2)
        .ok_or(FontDecodeError::MalformedHeader("truncated u16"))?;
    let arr: [u8; 2] = slice
        .try_into()
        .map_err(|_| FontDecodeError::MalformedHeader("invalid u16 slice"))?;
    Ok(u16::from_be_bytes(arr))
}

fn read_u32_be(bytes: &[u8], offset: usize) -> Result<u32, FontDecodeError> {
    let slice = bytes
        .get(offset..offset + 4)
        .ok_or(FontDecodeError::MalformedHeader("truncated u32"))?;
    let arr: [u8; 4] = slice
        .try_into()
        .map_err(|_| FontDecodeError::MalformedHeader("invalid u32 slice"))?;
    Ok(u32::from_be_bytes(arr))
}

fn parse_woff1_directory(
    bytes: &[u8],
    num_tables: usize,
) -> Result<Vec<Woff1TableEntry>, FontDecodeError> {
    let dir_end = WOFF1_HEADER_LEN
        .checked_add(
            num_tables
                .checked_mul(WOFF1_DIR_ENTRY_LEN)
                .ok_or(FontDecodeError::MalformedHeader("directory size overflow"))?,
        )
        .ok_or(FontDecodeError::MalformedHeader(
            "directory offset overflow",
        ))?;
    if dir_end > bytes.len() {
        return Err(FontDecodeError::MalformedHeader(
            "table directory exceeds input",
        ));
    }
    let mut entries = Vec::with_capacity(num_tables);
    for i in 0..num_tables {
        let base = WOFF1_HEADER_LEN + i * WOFF1_DIR_ENTRY_LEN;
        let tag_slice = bytes
            .get(base..base + 4)
            .ok_or(FontDecodeError::MalformedTable("truncated tag"))?;
        let tag: [u8; 4] = tag_slice
            .try_into()
            .map_err(|_| FontDecodeError::MalformedTable("invalid tag slice"))?;
        let offset = read_u32_be(bytes, base + 4)? as usize;
        let comp_len = read_u32_be(bytes, base + 8)? as usize;
        let orig_len = read_u32_be(bytes, base + 12)? as usize;
        let orig_checksum = read_u32_be(bytes, base + 16)?;
        if orig_len > MAX_DECODED_BYTES {
            return Err(FontDecodeError::TooLarge);
        }
        let end = offset
            .checked_add(comp_len)
            .ok_or(FontDecodeError::MalformedTable("table offset overflow"))?;
        if end > bytes.len() {
            return Err(FontDecodeError::MalformedTable("table slice out of bounds"));
        }
        if comp_len > orig_len {
            return Err(FontDecodeError::MalformedTable(
                "compressed length exceeds original length",
            ));
        }
        entries.push(Woff1TableEntry {
            tag,
            offset,
            comp_len,
            orig_len,
            orig_checksum,
        });
    }
    Ok(entries)
}

fn decode_woff1_table(bytes: &[u8], entry: &Woff1TableEntry) -> Result<Vec<u8>, FontDecodeError> {
    let raw = bytes
        .get(entry.offset..entry.offset + entry.comp_len)
        .ok_or(FontDecodeError::MalformedTable("table slice out of bounds"))?;
    if entry.comp_len == entry.orig_len {
        return Ok(raw.to_vec());
    }
    let limit = (entry.orig_len as u64).saturating_add(1);
    let mut decoder = ZlibDecoder::new(raw).take(limit);
    let mut out = Vec::with_capacity(entry.orig_len);
    decoder
        .read_to_end(&mut out)
        .map_err(|e| FontDecodeError::DecompressFailed(e.to_string()))?;
    if out.len() != entry.orig_len {
        return Err(FontDecodeError::MalformedTable(
            "decompressed table size mismatch",
        ));
    }
    Ok(out)
}

fn decode_woff1(bytes: &[u8]) -> Result<Vec<u8>, FontDecodeError> {
    if bytes.len() < WOFF1_HEADER_LEN {
        return Err(FontDecodeError::MalformedHeader("WOFF1 header truncated"));
    }
    let flavor = read_u32_be(bytes, 4)?;
    let declared_len = read_u32_be(bytes, 8)? as usize;
    let num_tables = read_u16_be(bytes, 12)? as usize;
    let reserved = read_u16_be(bytes, 14)?;
    let total_sfnt_size = read_u32_be(bytes, 16)? as usize;

    if declared_len > bytes.len() {
        return Err(FontDecodeError::MalformedHeader(
            "declared length exceeds input",
        ));
    }
    if reserved != 0 {
        return Err(FontDecodeError::MalformedHeader("reserved field non-zero"));
    }
    if num_tables == 0 || num_tables > MAX_TABLES {
        return Err(FontDecodeError::MalformedHeader("invalid table count"));
    }
    if total_sfnt_size > MAX_DECODED_BYTES {
        return Err(FontDecodeError::TooLarge);
    }

    let mut entries = parse_woff1_directory(bytes, num_tables)?;
    entries.sort_by_key(|e| e.tag);

    let sfnt_records_end = SFNT_HEADER_LEN
        .checked_add(
            num_tables
                .checked_mul(SFNT_RECORD_LEN)
                .ok_or(FontDecodeError::MalformedHeader("SFNT records overflow"))?,
        )
        .ok_or(FontDecodeError::MalformedHeader("SFNT offset overflow"))?;

    let mut decoded_tables = Vec::with_capacity(num_tables);
    let mut total_bytes = sfnt_records_end;
    for entry in &entries {
        let data = decode_woff1_table(bytes, entry)?;
        let padded_len = (data.len() + 3) & !3;
        total_bytes = total_bytes
            .checked_add(padded_len)
            .ok_or(FontDecodeError::TooLarge)?;
        if total_bytes > MAX_DECODED_BYTES {
            return Err(FontDecodeError::TooLarge);
        }
        decoded_tables.push((entry, data));
    }

    let sfnt = assemble_sfnt(
        flavor,
        num_tables,
        sfnt_records_end,
        total_bytes,
        &decoded_tables,
    )?;
    FontRef::new(&sfnt).map_err(|_| FontDecodeError::InvalidSfnt)?;
    Ok(sfnt)
}

fn assemble_sfnt(
    flavor: u32,
    num_tables: usize,
    records_end: usize,
    total_bytes: usize,
    tables: &[(&Woff1TableEntry, Vec<u8>)],
) -> Result<Vec<u8>, FontDecodeError> {
    let n = num_tables as u16;
    let max_pow2 = 1u16.checked_shl(15 - n.leading_zeros()).unwrap_or(1);
    let search_range = max_pow2.saturating_mul(16);
    let entry_selector = 15u16.saturating_sub(n.leading_zeros() as u16);
    let range_shift = n.saturating_mul(16).saturating_sub(search_range);

    let mut out = Vec::with_capacity(total_bytes);
    out.extend_from_slice(&flavor.to_be_bytes());
    out.extend_from_slice(&n.to_be_bytes());
    out.extend_from_slice(&search_range.to_be_bytes());
    out.extend_from_slice(&entry_selector.to_be_bytes());
    out.extend_from_slice(&range_shift.to_be_bytes());

    let mut data_offset = records_end;
    for (entry, data) in tables {
        let offset_u32 = u32::try_from(data_offset).map_err(|_| FontDecodeError::TooLarge)?;
        let len_u32 = u32::try_from(data.len()).map_err(|_| FontDecodeError::TooLarge)?;
        out.extend_from_slice(&entry.tag);
        out.extend_from_slice(&entry.orig_checksum.to_be_bytes());
        out.extend_from_slice(&offset_u32.to_be_bytes());
        out.extend_from_slice(&len_u32.to_be_bytes());
        let padded_len = (data.len() + 3) & !3;
        data_offset = data_offset
            .checked_add(padded_len)
            .ok_or(FontDecodeError::TooLarge)?;
    }

    for (_, data) in tables {
        out.extend_from_slice(data);
        let pad = (4 - (data.len() & 3)) & 3;
        out.resize(out.len() + pad, 0);
    }
    Ok(out)
}

fn read_uint_base128(bytes: &[u8], pos: &mut usize) -> Result<u32, FontDecodeError> {
    let mut accum: u32 = 0;
    for i in 0..5 {
        let &byte = bytes
            .get(*pos)
            .ok_or(FontDecodeError::MalformedTable("truncated UIntBase128"))?;
        *pos += 1;
        if i == 0 && byte == 0x80 {
            return Err(FontDecodeError::MalformedTable(
                "leading zero in UIntBase128",
            ));
        }
        if (accum & 0xFE00_0000) != 0 {
            return Err(FontDecodeError::MalformedTable("UIntBase128 overflow"));
        }
        accum = (accum << 7) | u32::from(byte & 0x7F);
        if (byte & 0x80) == 0 {
            return Ok(accum);
        }
    }
    Err(FontDecodeError::MalformedTable(
        "UIntBase128 exceeds 5 bytes",
    ))
}

fn skip_woff2_directory(bytes: &[u8], num_tables: usize) -> Result<usize, FontDecodeError> {
    let mut pos = WOFF2_HEADER_LEN;
    for _ in 0..num_tables {
        let &flags = bytes
            .get(pos)
            .ok_or(FontDecodeError::MalformedTable("truncated WOFF2 flags"))?;
        pos += 1;
        let tag_index = (flags & 0x3F) as usize;
        if tag_index == WOFF2_KNOWN_TAGS {
            if pos.checked_add(4).is_none_or(|end| end > bytes.len()) {
                return Err(FontDecodeError::MalformedTable("truncated WOFF2 tag"));
            }
            pos += 4;
        }
        let transform_ver = (flags >> 6) & 0x03;
        let _orig_len = read_uint_base128(bytes, &mut pos)?;
        // glyf (10) and loca (11) are transformed when transform_ver == 0;
        // other tables are transformed when transform_ver != 0.
        let is_glyf_or_loca = tag_index == 10 || tag_index == 11;
        let has_transform = if is_glyf_or_loca {
            transform_ver == 0
        } else {
            transform_ver != 0
        };
        if has_transform {
            let _xform_len = read_uint_base128(bytes, &mut pos)?;
        }
    }
    Ok(pos)
}

fn decode_woff2(bytes: &[u8]) -> Result<Vec<u8>, FontDecodeError> {
    if bytes.len() < WOFF2_HEADER_LEN {
        return Err(FontDecodeError::MalformedHeader("WOFF2 header truncated"));
    }
    let declared_len = read_u32_be(bytes, 8)? as usize;
    let num_tables = read_u16_be(bytes, 12)? as usize;
    let reserved = read_u16_be(bytes, 14)?;
    let total_sfnt_size = read_u32_be(bytes, 16)? as usize;
    let total_comp_size = read_u32_be(bytes, 20)? as usize;

    if declared_len > bytes.len() {
        return Err(FontDecodeError::MalformedHeader(
            "declared WOFF2 length exceeds input",
        ));
    }
    if reserved != 0 {
        return Err(FontDecodeError::MalformedHeader("reserved field non-zero"));
    }
    if num_tables == 0 || num_tables > MAX_TABLES {
        return Err(FontDecodeError::MalformedHeader("invalid table count"));
    }
    if total_sfnt_size > MAX_DECODED_BYTES {
        return Err(FontDecodeError::TooLarge);
    }

    let payload_start = skip_woff2_directory(bytes, num_tables)?;
    let payload_end = payload_start
        .checked_add(total_comp_size)
        .ok_or(FontDecodeError::MalformedHeader("payload offset overflow"))?;
    let payload = bytes
        .get(payload_start..payload_end)
        .ok_or(FontDecodeError::MalformedHeader(
            "WOFF2 Brotli payload truncated",
        ))?;

    let mut decompressor =
        brotli::Decompressor::new(payload, 4096).take((MAX_DECODED_BYTES as u64).saturating_add(1));
    let mut decompressed = Vec::new();
    decompressor
        .read_to_end(&mut decompressed)
        .map_err(|e| FontDecodeError::DecompressFailed(e.to_string()))?;
    if decompressed.len() > MAX_DECODED_BYTES {
        return Err(FontDecodeError::TooLarge);
    }
    if FontRef::new(&decompressed).is_ok() {
        return Ok(decompressed);
    }
    Err(FontDecodeError::UnsupportedWoff2(
        "Brotli payload decoded cleanly but SFNT table reconstruction is pending",
    ))
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use flate2::Compression;
    use flate2::write::ZlibEncoder;

    use super::*;
    use crate::fonts::resolve_bundled_orlo_font;

    fn build_woff1_from_sfnt(sfnt: &[u8]) -> Vec<u8> {
        let flavor = u32::from_be_bytes([sfnt[0], sfnt[1], sfnt[2], sfnt[3]]);
        let num_tables = u16::from_be_bytes([sfnt[4], sfnt[5]]) as usize;

        struct Rec {
            tag: [u8; 4],
            checksum: u32,
            orig_len: u32,
            comp: Vec<u8>,
        }

        let mut recs = Vec::with_capacity(num_tables);
        for i in 0..num_tables {
            let base = SFNT_HEADER_LEN + i * SFNT_RECORD_LEN;
            let tag = [sfnt[base], sfnt[base + 1], sfnt[base + 2], sfnt[base + 3]];
            let checksum = u32::from_be_bytes([
                sfnt[base + 4],
                sfnt[base + 5],
                sfnt[base + 6],
                sfnt[base + 7],
            ]);
            let offset = u32::from_be_bytes([
                sfnt[base + 8],
                sfnt[base + 9],
                sfnt[base + 10],
                sfnt[base + 11],
            ]) as usize;
            let orig_len = u32::from_be_bytes([
                sfnt[base + 12],
                sfnt[base + 13],
                sfnt[base + 14],
                sfnt[base + 15],
            ]);
            let raw = &sfnt[offset..offset + orig_len as usize];
            let mut enc = ZlibEncoder::new(Vec::new(), Compression::fast());
            let _ = enc.write_all(raw);
            let compressed = enc.finish().unwrap_or_else(|_| raw.to_vec());
            let comp = if compressed.len() < raw.len() {
                compressed
            } else {
                raw.to_vec()
            };
            recs.push(Rec {
                tag,
                checksum,
                orig_len,
                comp,
            });
        }

        let dir_end = WOFF1_HEADER_LEN + num_tables * WOFF1_DIR_ENTRY_LEN;
        let mut data_buf = Vec::new();
        let mut dir_buf = Vec::with_capacity(num_tables * WOFF1_DIR_ENTRY_LEN);
        for rec in &recs {
            let offset = (dir_end + data_buf.len()) as u32;
            dir_buf.extend_from_slice(&rec.tag);
            dir_buf.extend_from_slice(&offset.to_be_bytes());
            dir_buf.extend_from_slice(&(rec.comp.len() as u32).to_be_bytes());
            dir_buf.extend_from_slice(&rec.orig_len.to_be_bytes());
            dir_buf.extend_from_slice(&rec.checksum.to_be_bytes());
            data_buf.extend_from_slice(&rec.comp);
            let pad = (4 - (rec.comp.len() & 3)) & 3;
            data_buf.resize(data_buf.len() + pad, 0);
        }

        let total_len = (dir_end + data_buf.len()) as u32;
        let mut out = Vec::with_capacity(total_len as usize);
        out.extend_from_slice(b"wOFF");
        out.extend_from_slice(&flavor.to_be_bytes());
        out.extend_from_slice(&total_len.to_be_bytes());
        out.extend_from_slice(&(num_tables as u16).to_be_bytes());
        out.extend_from_slice(&0u16.to_be_bytes());
        out.extend_from_slice(&(sfnt.len() as u32).to_be_bytes());
        out.extend_from_slice(&1u16.to_be_bytes());
        out.extend_from_slice(&0u16.to_be_bytes());
        out.extend_from_slice(&[0u8; 20]); // meta + priv offsets/lengths
        out.extend_from_slice(&dir_buf);
        out.extend_from_slice(&data_buf);
        out
    }

    #[test]
    fn sfnt_passthrough_validates_orlo_font() {
        let orlo = resolve_bundled_orlo_font(None, 400, false);
        let decoded = decode_web_font(orlo);
        assert!(decoded.is_ok());
        if let Ok(bytes) = decoded {
            assert_eq!(bytes, orlo);
            assert!(FontRef::new(&bytes).is_ok());
        }
    }

    #[test]
    fn woff1_round_trip_decodes_to_valid_sfnt() {
        let orlo = resolve_bundled_orlo_font(None, 400, false);
        let woff1 = build_woff1_from_sfnt(orlo);
        assert_eq!(&woff1[..4], b"wOFF");
        let decoded = decode_web_font(&woff1);
        assert!(decoded.is_ok(), "decode failed: {decoded:?}");
        if let Ok(sfnt) = decoded {
            assert!(FontRef::new(&sfnt).is_ok());
        }
    }

    #[test]
    fn rejects_empty_unknown_malformed_and_oversized_inputs() {
        assert_eq!(decode_web_font(&[]), Err(FontDecodeError::Empty));
        assert_eq!(
            decode_web_font(b"NOPE1234"),
            Err(FontDecodeError::UnknownFormat)
        );
        assert!(matches!(
            decode_web_font(b"wOFFshort"),
            Err(FontDecodeError::MalformedHeader(_))
        ));
        assert!(matches!(
            decode_web_font(b"wOF2short"),
            Err(FontDecodeError::MalformedHeader(_))
        ));
        let oversized = vec![0u8; MAX_INPUT_BYTES + 1];
        assert_eq!(decode_web_font(&oversized), Err(FontDecodeError::TooLarge));
    }

    #[test]
    fn woff2_validates_header_and_brotli_without_panicking() {
        // Minimal WOFF2 header with 1 table (flag 0 = cmap, orig_len = 4, no transform)
        // followed by a brotli-compressed payload that is not a valid SFNT.
        let mut comp = Vec::new();
        {
            let mut writer = brotli::CompressorWriter::new(&mut comp, 4096, 1, 20);
            let _ = writer.write_all(b"test");
        }
        let mut buf = Vec::new();
        buf.extend_from_slice(b"wOF2");
        buf.extend_from_slice(&0x0001_0000u32.to_be_bytes());
        let total_len = (WOFF2_HEADER_LEN + 2 + comp.len()) as u32;
        buf.extend_from_slice(&total_len.to_be_bytes());
        buf.extend_from_slice(&1u16.to_be_bytes());
        buf.extend_from_slice(&0u16.to_be_bytes());
        buf.extend_from_slice(&16u32.to_be_bytes());
        buf.extend_from_slice(&(comp.len() as u32).to_be_bytes());
        buf.extend_from_slice(&1u16.to_be_bytes());
        buf.extend_from_slice(&0u16.to_be_bytes());
        buf.extend_from_slice(&[0u8; 20]);
        buf.push(0x00); // known tag 0, transform_ver 0
        buf.push(0x04); // orig_len = 4
        buf.extend_from_slice(&comp);

        let res = decode_web_font(&buf);
        assert!(matches!(res, Err(FontDecodeError::UnsupportedWoff2(_))));
    }
}
