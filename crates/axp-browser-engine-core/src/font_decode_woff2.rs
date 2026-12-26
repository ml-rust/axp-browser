//! WOFF2 container parsing, Brotli decompression, and transformed table reconstruction.

use std::io::Read;

use skrifa::FontRef;

use crate::font_decode::{
    FontDecodeError, MAX_DECODED_BYTES, MAX_TABLES, SFNT_HEADER_LEN, SFNT_RECORD_LEN,
    WOFF2_HEADER_LEN, WOFF2_KNOWN_TAGS, read_u16_be, read_u32_be, read_uint_base128,
};

/// W3C WOFF2 File Format 1.0 known table tags (indices `0..=62`).
const KNOWN_TABLE_TAGS: [&[u8; 4]; WOFF2_KNOWN_TAGS] = [
    b"cmap", b"head", b"hhea", b"hmtx", b"maxp", b"name", b"OS/2", b"post", // 0..7
    b"cvt ", b"fpgm", b"glyf", b"loca", b"prep", b"CFF ", b"VORG", b"EBDT", // 8..15
    b"EBLC", b"gasp", b"hdmx", b"kern", b"LTSH", b"PCLT", b"VDMX", b"vhea", // 16..23
    b"vmtx", b"BASE", b"GDEF", b"GPOS", b"GSUB", b"EBSC", b"JSTF", b"MATH", // 24..31
    b"CBDT", b"CBLC", b"COLR", b"CPAL", b"SVG ", b"sbix", b"acnt", b"avar", // 32..39
    b"bdat", b"bloc", b"bsln", b"cvar", b"fdsc", b"feat", b"fmtx", b"fvar", // 40..47
    b"gvar", b"hsty", b"just", b"lcar", b"mort", b"morx", b"opbd", b"prop", // 48..55
    b"trak", b"Zapf", b"Silf", b"Glat", b"Gloc", b"Feat", b"Sill", // 56..62
];

/// Parsed WOFF2 table directory entry.
struct Woff2TableEntry {
    tag: [u8; 4],
    orig_len: usize,
    transform_ver: u8,
    transformed: bool,
    transform_len: usize,
}

/// Decoded table ready for SFNT reassembly.
struct SfntTable {
    tag: [u8; 4],
    data: Vec<u8>,
}

/// Cursor over a byte slice returning `FontDecodeError::MalformedTable` on EOF.
struct ByteCursor<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> ByteCursor<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    fn read_u8(&mut self) -> Result<u8, FontDecodeError> {
        let &b = self
            .data
            .get(self.pos)
            .ok_or(FontDecodeError::MalformedTable("unexpected EOF reading u8"))?;
        self.pos += 1;
        Ok(b)
    }

    fn read_u16(&mut self) -> Result<u16, FontDecodeError> {
        let slice = self.take(2)?;
        Ok(u16::from_be_bytes([slice[0], slice[1]]))
    }

    fn read_i16(&mut self) -> Result<i16, FontDecodeError> {
        Ok(self.read_u16()? as i16)
    }

    fn read_u32(&mut self) -> Result<u32, FontDecodeError> {
        let slice = self.take(4)?;
        Ok(u32::from_be_bytes([slice[0], slice[1], slice[2], slice[3]]))
    }

    fn take(&mut self, len: usize) -> Result<&'a [u8], FontDecodeError> {
        let end = self
            .pos
            .checked_add(len)
            .ok_or(FontDecodeError::MalformedTable("cursor offset overflow"))?;
        let slice = self
            .data
            .get(self.pos..end)
            .ok_or(FontDecodeError::MalformedTable("truncated WOFF2 stream"))?;
        self.pos = end;
        Ok(slice)
    }

    fn read_255_u16(&mut self) -> Result<u16, FontDecodeError> {
        let code = self.read_u8()?;
        match code {
            253 => self.read_u16(),
            254 => Ok(506u16.saturating_add(u16::from(self.read_u8()?))),
            255 => Ok(253u16.saturating_add(u16::from(self.read_u8()?))),
            _ => Ok(u16::from(code)),
        }
    }
}

/// Decode a WOFF2 byte buffer into a validated SFNT byte vector.
pub(super) fn decode_woff2(bytes: &[u8]) -> Result<Vec<u8>, FontDecodeError> {
    if bytes.len() < WOFF2_HEADER_LEN {
        return Err(FontDecodeError::MalformedHeader("WOFF2 header truncated"));
    }
    let flavor = read_u32_be(bytes, 4)?;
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

    let (entries, payload_start) = parse_woff2_directory(bytes, num_tables)?;
    let payload_end = payload_start
        .checked_add(total_comp_size)
        .ok_or(FontDecodeError::MalformedHeader("payload offset overflow"))?;
    let payload = bytes
        .get(payload_start..payload_end)
        .ok_or(FontDecodeError::MalformedHeader(
            "WOFF2 Brotli payload truncated",
        ))?;

    let decompressed = decompress_brotli(payload)?;
    let tables = reconstruct_tables(&entries, &decompressed)?;
    let sfnt = assemble_sfnt_with_checksums(flavor, tables)?;
    FontRef::new(&sfnt).map_err(|_| FontDecodeError::InvalidSfnt)?;
    Ok(sfnt)
}

fn parse_woff2_directory(
    bytes: &[u8],
    num_tables: usize,
) -> Result<(Vec<Woff2TableEntry>, usize), FontDecodeError> {
    let mut pos = WOFF2_HEADER_LEN;
    let mut entries = Vec::with_capacity(num_tables);
    for _ in 0..num_tables {
        let &flags = bytes
            .get(pos)
            .ok_or(FontDecodeError::MalformedTable("truncated WOFF2 flags"))?;
        pos += 1;
        let tag_idx = (flags & 0x3F) as usize;
        let tag: [u8; 4] = if tag_idx == WOFF2_KNOWN_TAGS {
            let slice = bytes
                .get(pos..pos + 4)
                .ok_or(FontDecodeError::MalformedTable("truncated WOFF2 tag"))?;
            pos += 4;
            [slice[0], slice[1], slice[2], slice[3]]
        } else {
            *KNOWN_TABLE_TAGS[tag_idx]
        };
        let transform_ver = (flags >> 6) & 0x03;
        let orig_len = read_uint_base128(bytes, &mut pos)? as usize;
        if orig_len > MAX_DECODED_BYTES {
            return Err(FontDecodeError::TooLarge);
        }
        let is_glyf_or_loca = tag == *b"glyf" || tag == *b"loca";
        let transformed = if is_glyf_or_loca {
            transform_ver == 0
        } else {
            transform_ver != 0
        };
        let transform_len = if transformed {
            let len = read_uint_base128(bytes, &mut pos)? as usize;
            if len > MAX_DECODED_BYTES {
                return Err(FontDecodeError::TooLarge);
            }
            len
        } else {
            orig_len
        };
        entries.push(Woff2TableEntry {
            tag,
            orig_len,
            transform_ver,
            transformed,
            transform_len,
        });
    }
    Ok((entries, pos))
}

fn decompress_brotli(payload: &[u8]) -> Result<Vec<u8>, FontDecodeError> {
    let limit = (MAX_DECODED_BYTES as u64).saturating_add(1);
    let mut decompressor = brotli::Decompressor::new(payload, 4096).take(limit);
    let mut out = Vec::new();
    decompressor
        .read_to_end(&mut out)
        .map_err(|e| FontDecodeError::DecompressFailed(e.to_string()))?;
    if out.len() > MAX_DECODED_BYTES {
        return Err(FontDecodeError::TooLarge);
    }
    Ok(out)
}

fn reconstruct_tables(
    entries: &[Woff2TableEntry],
    stream: &[u8],
) -> Result<Vec<SfntTable>, FontDecodeError> {
    let mut offset = 0usize;
    let mut raw_slices: Vec<(&Woff2TableEntry, &[u8])> = Vec::with_capacity(entries.len());
    for entry in entries {
        if entry.transformed && entry.tag == *b"loca" && entry.transform_len != 0 {
            return Err(FontDecodeError::MalformedTable(
                "transformed loca must have zero transform length",
            ));
        }
        let end = offset
            .checked_add(entry.transform_len)
            .ok_or(FontDecodeError::MalformedTable("table stream overflow"))?;
        let slice = stream
            .get(offset..end)
            .ok_or(FontDecodeError::MalformedTable(
                "WOFF2 decompressed stream shorter than directory",
            ))?;
        offset = end;
        raw_slices.push((entry, slice));
    }

    let mut hhea_slice: Option<&[u8]> = None;
    let mut maxp_slice: Option<&[u8]> = None;
    for (entry, slice) in &raw_slices {
        if entry.tag == *b"hhea" && !entry.transformed {
            hhea_slice = Some(slice);
        } else if entry.tag == *b"maxp" && !entry.transformed {
            maxp_slice = Some(slice);
        }
    }

    let mut decoded_glyf: Option<Vec<u8>> = None;
    let mut decoded_loca: Option<Vec<u8>> = None;
    let mut glyph_x_mins: Option<Vec<i16>> = None;
    for (entry, slice) in &raw_slices {
        if entry.tag == *b"glyf" && entry.transformed {
            if entry.transform_ver != 0 {
                return Err(FontDecodeError::UnsupportedWoff2(
                    "unsupported glyf transform version",
                ));
            }
            let decoded = reconstruct_glyf_loca(slice)?;
            decoded_glyf = Some(decoded.glyf);
            decoded_loca = Some(decoded.loca);
            glyph_x_mins = Some(decoded.x_mins);
        }
    }

    let mut tables = Vec::with_capacity(entries.len());
    let mut total_bytes = SFNT_HEADER_LEN
        .checked_add(entries.len().saturating_mul(SFNT_RECORD_LEN))
        .ok_or(FontDecodeError::TooLarge)?;

    for (entry, slice) in raw_slices {
        let data = if entry.tag == *b"glyf" && entry.transformed {
            decoded_glyf
                .take()
                .ok_or(FontDecodeError::MalformedTable("missing decoded glyf"))?
        } else if entry.tag == *b"loca" && entry.transformed {
            decoded_loca.take().ok_or(FontDecodeError::MalformedTable(
                "transformed loca without transformed glyf",
            ))?
        } else if entry.tag == *b"hmtx" && entry.transformed {
            if entry.transform_ver != 1 {
                return Err(FontDecodeError::UnsupportedWoff2(
                    "unsupported hmtx transform version",
                ));
            }
            reconstruct_hmtx(slice, hhea_slice, maxp_slice, glyph_x_mins.as_deref())?
        } else if entry.transformed {
            return Err(FontDecodeError::UnsupportedWoff2(
                "unsupported table transform",
            ));
        } else {
            if slice.len() != entry.orig_len {
                return Err(FontDecodeError::MalformedTable(
                    "pass-through table length mismatch",
                ));
            }
            slice.to_vec()
        };
        let padded_len = (data.len() + 3) & !3;
        total_bytes = total_bytes
            .checked_add(padded_len)
            .ok_or(FontDecodeError::TooLarge)?;
        if total_bytes > MAX_DECODED_BYTES {
            return Err(FontDecodeError::TooLarge);
        }
        tables.push(SfntTable {
            tag: entry.tag,
            data,
        });
    }
    Ok(tables)
}

struct DecodedGlyfLoca {
    glyf: Vec<u8>,
    loca: Vec<u8>,
    x_mins: Vec<i16>,
}

fn reconstruct_glyf_loca(data: &[u8]) -> Result<DecodedGlyfLoca, FontDecodeError> {
    let mut hdr = ByteCursor::new(data);
    let _reserved = hdr.read_u16()?;
    let option_flags = hdr.read_u16()?;
    let num_glyphs = hdr.read_u16()? as usize;
    let index_format = hdr.read_u16()?;
    if index_format > 1 {
        return Err(FontDecodeError::MalformedTable("invalid loca index format"));
    }
    let n_contour_len = hdr.read_u32()? as usize;
    let n_points_len = hdr.read_u32()? as usize;
    let flag_len = hdr.read_u32()? as usize;
    let glyph_len = hdr.read_u32()? as usize;
    let composite_len = hdr.read_u32()? as usize;
    let bbox_len = hdr.read_u32()? as usize;
    let instruction_len = hdr.read_u32()? as usize;

    let mut n_contour = ByteCursor::new(hdr.take(n_contour_len)?);
    let mut n_points = ByteCursor::new(hdr.take(n_points_len)?);
    let mut flags = ByteCursor::new(hdr.take(flag_len)?);
    let mut glyph_stream = ByteCursor::new(hdr.take(glyph_len)?);
    let mut composite = ByteCursor::new(hdr.take(composite_len)?);
    let mut bbox = ByteCursor::new(hdr.take(bbox_len)?);
    let mut instructions = ByteCursor::new(hdr.take(instruction_len)?);

    let bitmap_len = num_glyphs.div_ceil(32).saturating_mul(4);
    let bbox_bitmap = bbox.take(bitmap_len)?;
    let _overlap_present = (option_flags & 1) != 0;

    let mut glyf_out = Vec::new();
    let mut loca_offsets = Vec::with_capacity(num_glyphs + 1);
    let mut x_mins = Vec::with_capacity(num_glyphs);

    for glyph_idx in 0..num_glyphs {
        let start = glyf_out.len();
        loca_offsets.push(start);
        let has_bbox = (bbox_bitmap[glyph_idx >> 3] & (0x80 >> (glyph_idx & 7))) != 0;
        let num_contours = n_contour.read_i16()?;
        if num_contours == 0 {
            x_mins.push(0);
            continue;
        }
        if num_contours > 0 {
            let x_min = decode_simple_glyph(
                num_contours as usize,
                has_bbox,
                &mut n_points,
                &mut flags,
                &mut glyph_stream,
                &mut bbox,
                &mut instructions,
                &mut glyf_out,
            )?;
            x_mins.push(x_min);
        } else {
            let x_min = decode_composite_glyph(
                has_bbox,
                &mut composite,
                &mut glyph_stream,
                &mut bbox,
                &mut instructions,
                &mut glyf_out,
            )?;
            x_mins.push(x_min);
        }
        // Align each glyph to 2 bytes (required for short `loca` offsets).
        if (glyf_out.len() & 1) != 0 {
            glyf_out.push(0);
        }
        if glyf_out.len() > MAX_DECODED_BYTES {
            return Err(FontDecodeError::TooLarge);
        }
    }
    loca_offsets.push(glyf_out.len());

    let mut loca_out =
        Vec::with_capacity(loca_offsets.len() * if index_format == 0 { 2 } else { 4 });
    if index_format == 0 {
        for off in loca_offsets {
            let half = u16::try_from(off / 2)
                .map_err(|_| FontDecodeError::MalformedTable("short loca offset overflow"))?;
            loca_out.extend_from_slice(&half.to_be_bytes());
        }
    } else {
        for off in loca_offsets {
            let off_u32 = u32::try_from(off).map_err(|_| FontDecodeError::TooLarge)?;
            loca_out.extend_from_slice(&off_u32.to_be_bytes());
        }
    }
    Ok(DecodedGlyfLoca {
        glyf: glyf_out,
        loca: loca_out,
        x_mins,
    })
}

#[allow(clippy::too_many_arguments)]
fn decode_simple_glyph(
    num_contours: usize,
    has_bbox: bool,
    n_points: &mut ByteCursor<'_>,
    flags: &mut ByteCursor<'_>,
    glyph_stream: &mut ByteCursor<'_>,
    bbox: &mut ByteCursor<'_>,
    instructions: &mut ByteCursor<'_>,
    out: &mut Vec<u8>,
) -> Result<i16, FontDecodeError> {
    let mut end_pts = Vec::with_capacity(num_contours);
    let mut total_points = 0usize;
    for _ in 0..num_contours {
        let count = n_points.read_255_u16()? as usize;
        total_points = total_points
            .checked_add(count)
            .ok_or(FontDecodeError::MalformedTable(
                "glyph point count overflow",
            ))?;
        let end_pt = u16::try_from(total_points.saturating_sub(1))
            .map_err(|_| FontDecodeError::MalformedTable("contour end point overflow"))?;
        end_pts.push(end_pt);
    }

    let mut on_curve = Vec::with_capacity(total_points);
    let mut xs = Vec::with_capacity(total_points);
    let mut ys = Vec::with_capacity(total_points);
    let (mut cur_x, mut cur_y) = (0i32, 0i32);
    let (mut min_x, mut min_y) = (i16::MAX, i16::MAX);
    let (mut max_x, mut max_y) = (i16::MIN, i16::MIN);

    for _ in 0..total_points {
        let f = flags.read_u8()?;
        on_curve.push((f & 0x80) == 0);
        let (dx, dy) = read_triplet(f & 0x7F, glyph_stream)?;
        cur_x = cur_x.saturating_add(dx);
        cur_y = cur_y.saturating_add(dy);
        let px = cur_x.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16;
        let py = cur_y.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16;
        xs.push(px);
        ys.push(py);
        min_x = min_x.min(px);
        max_x = max_x.max(px);
        min_y = min_y.min(py);
        max_y = max_y.max(py);
    }

    let (x_min, y_min, x_max, y_max) = if has_bbox {
        (
            bbox.read_i16()?,
            bbox.read_i16()?,
            bbox.read_i16()?,
            bbox.read_i16()?,
        )
    } else if total_points == 0 {
        (0, 0, 0, 0)
    } else {
        (min_x, min_y, max_x, max_y)
    };

    let instr_len = glyph_stream.read_255_u16()?;
    let instr_bytes = instructions.take(instr_len as usize)?;

    out.extend_from_slice(&(num_contours as i16).to_be_bytes());
    out.extend_from_slice(&x_min.to_be_bytes());
    out.extend_from_slice(&y_min.to_be_bytes());
    out.extend_from_slice(&x_max.to_be_bytes());
    out.extend_from_slice(&y_max.to_be_bytes());
    for end_pt in end_pts {
        out.extend_from_slice(&end_pt.to_be_bytes());
    }
    out.extend_from_slice(&instr_len.to_be_bytes());
    out.extend_from_slice(instr_bytes);

    encode_simple_coords(&on_curve, &xs, &ys, out);
    Ok(x_min)
}

fn read_triplet(val: u8, stream: &mut ByteCursor<'_>) -> Result<(i32, i32), FontDecodeError> {
    if val < 10 {
        let b0 = i32::from(stream.read_u8()?);
        let dy = ((i32::from(val) & 14) << 7) + b0;
        Ok((0, if (val & 1) == 0 { -dy } else { dy }))
    } else if val < 20 {
        let b0 = i32::from(stream.read_u8()?);
        let dx = (((i32::from(val) - 10) & 14) << 7) + b0;
        Ok((if (val & 1) == 0 { -dx } else { dx }, 0))
    } else if val < 84 {
        let b0 = i32::from(stream.read_u8()?);
        let v = i32::from(val - 20);
        let dx = 1 + (v & 0x30) + (b0 >> 4);
        let dy = 1 + ((v & 0x0C) << 2) + (b0 & 0x0F);
        let sx = if (v & 0x01) != 0 { dx } else { -dx };
        let sy = if (v & 0x02) != 0 { dy } else { -dy };
        Ok((sx, sy))
    } else if val < 120 {
        let b0 = i32::from(stream.read_u8()?);
        let b1 = i32::from(stream.read_u8()?);
        let v = i32::from(val - 84);
        let dx = 1 + b0 + ((v / 12) << 8);
        let dy = 1 + b1 + (((v % 12) >> 2) << 8);
        let sx = if (v & 0x01) != 0 { dx } else { -dx };
        let sy = if (v & 0x02) != 0 { dy } else { -dy };
        Ok((sx, sy))
    } else if val < 124 {
        let b0 = i32::from(stream.read_u8()?);
        let b1 = i32::from(stream.read_u8()?);
        let b2 = i32::from(stream.read_u8()?);
        let v = val - 120;
        let dx = (b0 << 4) | (b1 >> 4);
        let dy = ((b1 & 0x0F) << 8) | b2;
        let sx = if (v & 0x01) != 0 { dx } else { -dx };
        let sy = if (v & 0x02) != 0 { dy } else { -dy };
        Ok((sx, sy))
    } else {
        let b0 = i32::from(stream.read_u8()?);
        let b1 = i32::from(stream.read_u8()?);
        let b2 = i32::from(stream.read_u8()?);
        let b3 = i32::from(stream.read_u8()?);
        let v = val - 124;
        let dx = (b0 << 8) | b1;
        let dy = (b2 << 8) | b3;
        let sx = if (v & 0x01) != 0 { dx } else { -dx };
        let sy = if (v & 0x02) != 0 { dy } else { -dy };
        Ok((sx, sy))
    }
}

fn encode_simple_coords(on_curve: &[bool], xs: &[i16], ys: &[i16], out: &mut Vec<u8>) {
    let mut x_buf = Vec::with_capacity(xs.len());
    let mut y_buf = Vec::with_capacity(ys.len());
    let (mut prev_x, mut prev_y) = (0i16, 0i16);

    for i in 0..xs.len() {
        let mut flag = u8::from(on_curve[i]);
        let dx = xs[i].wrapping_sub(prev_x);
        prev_x = xs[i];
        if dx == 0 {
            flag |= 0x10;
        } else if dx > 0 && dx <= 255 {
            flag |= 0x02 | 0x10;
            x_buf.push(dx as u8);
        } else if (-255..0).contains(&dx) {
            flag |= 0x02;
            x_buf.push((-dx) as u8);
        } else {
            x_buf.extend_from_slice(&dx.to_be_bytes());
        }

        let dy = ys[i].wrapping_sub(prev_y);
        prev_y = ys[i];
        if dy == 0 {
            flag |= 0x20;
        } else if dy > 0 && dy <= 255 {
            flag |= 0x04 | 0x20;
            y_buf.push(dy as u8);
        } else if (-255..0).contains(&dy) {
            flag |= 0x04;
            y_buf.push((-dy) as u8);
        } else {
            y_buf.extend_from_slice(&dy.to_be_bytes());
        }
        out.push(flag);
    }
    out.extend_from_slice(&x_buf);
    out.extend_from_slice(&y_buf);
}

fn decode_composite_glyph(
    has_bbox: bool,
    composite: &mut ByteCursor<'_>,
    glyph_stream: &mut ByteCursor<'_>,
    bbox: &mut ByteCursor<'_>,
    instructions: &mut ByteCursor<'_>,
    out: &mut Vec<u8>,
) -> Result<i16, FontDecodeError> {
    if !has_bbox {
        return Err(FontDecodeError::MalformedTable(
            "composite glyph missing explicit bbox",
        ));
    }
    let x_min = bbox.read_i16()?;
    let y_min = bbox.read_i16()?;
    let x_max = bbox.read_i16()?;
    let y_max = bbox.read_i16()?;
    out.extend_from_slice(&(-1i16).to_be_bytes());
    out.extend_from_slice(&x_min.to_be_bytes());
    out.extend_from_slice(&y_min.to_be_bytes());
    out.extend_from_slice(&x_max.to_be_bytes());
    out.extend_from_slice(&y_max.to_be_bytes());

    let mut has_instructions = false;
    loop {
        let flags = composite.read_u16()?;
        let glyph_index = composite.read_u16()?;
        out.extend_from_slice(&flags.to_be_bytes());
        out.extend_from_slice(&glyph_index.to_be_bytes());
        let arg_bytes = if (flags & 0x0001) != 0 { 4 } else { 2 };
        out.extend_from_slice(composite.take(arg_bytes)?);
        let xform_bytes = if (flags & 0x0008) != 0 {
            2
        } else if (flags & 0x0040) != 0 {
            4
        } else if (flags & 0x0080) != 0 {
            8
        } else {
            0
        };
        if xform_bytes > 0 {
            out.extend_from_slice(composite.take(xform_bytes)?);
        }
        has_instructions |= (flags & 0x0100) != 0;
        if (flags & 0x0020) == 0 {
            break;
        }
    }
    if has_instructions {
        let instr_len = glyph_stream.read_255_u16()?;
        let instr_bytes = instructions.take(instr_len as usize)?;
        out.extend_from_slice(&instr_len.to_be_bytes());
        out.extend_from_slice(instr_bytes);
    }
    Ok(x_min)
}

fn reconstruct_hmtx(
    data: &[u8],
    hhea_slice: Option<&[u8]>,
    maxp_slice: Option<&[u8]>,
    glyph_x_mins: Option<&[i16]>,
) -> Result<Vec<u8>, FontDecodeError> {
    let hhea = hhea_slice.ok_or(FontDecodeError::MalformedTable(
        "transformed hmtx requires hhea table",
    ))?;
    let maxp = maxp_slice.ok_or(FontDecodeError::MalformedTable(
        "transformed hmtx requires maxp table",
    ))?;
    let num_h_metrics = read_u16_be(hhea, 34)? as usize;
    let num_glyphs = read_u16_be(maxp, 4)? as usize;
    if num_h_metrics > num_glyphs {
        return Err(FontDecodeError::MalformedTable(
            "numberOfHMetrics exceeds numGlyphs",
        ));
    }

    let mut cur = ByteCursor::new(data);
    let flags = cur.read_u8()?;
    let omit_prop_lsb = (flags & 0x01) != 0;
    let omit_mono_lsb = (flags & 0x02) != 0;

    let mut advances = Vec::with_capacity(num_h_metrics);
    for _ in 0..num_h_metrics {
        advances.push(cur.read_u16()?);
    }

    let mut out = Vec::with_capacity(num_h_metrics * 4 + (num_glyphs - num_h_metrics) * 2);
    for (i, adv) in advances.into_iter().enumerate() {
        let lsb = if omit_prop_lsb {
            let mins = glyph_x_mins.ok_or(FontDecodeError::MalformedTable(
                "omitted hmtx LSB requires transformed glyf",
            ))?;
            *mins.get(i).ok_or(FontDecodeError::MalformedTable(
                "hmtx glyph index out of range",
            ))?
        } else {
            cur.read_i16()?
        };
        out.extend_from_slice(&adv.to_be_bytes());
        out.extend_from_slice(&lsb.to_be_bytes());
    }

    for i in num_h_metrics..num_glyphs {
        let lsb = if omit_mono_lsb {
            let mins = glyph_x_mins.ok_or(FontDecodeError::MalformedTable(
                "omitted hmtx mono LSB requires transformed glyf",
            ))?;
            *mins.get(i).ok_or(FontDecodeError::MalformedTable(
                "hmtx glyph index out of range",
            ))?
        } else {
            cur.read_i16()?
        };
        out.extend_from_slice(&lsb.to_be_bytes());
    }
    Ok(out)
}

fn table_checksum(data: &[u8], is_head: bool) -> u32 {
    let mut sum = 0u32;
    let mut idx = 0usize;
    while idx < data.len() {
        let mut word = [0u8; 4];
        for (j, slot) in word.iter_mut().enumerate() {
            let pos = idx + j;
            if pos < data.len() && !(is_head && (8..12).contains(&pos)) {
                *slot = data[pos];
            }
        }
        sum = sum.wrapping_add(u32::from_be_bytes(word));
        idx += 4;
    }
    sum
}

fn assemble_sfnt_with_checksums(
    flavor: u32,
    mut tables: Vec<SfntTable>,
) -> Result<Vec<u8>, FontDecodeError> {
    tables.sort_by_key(|t| t.tag);
    let num_tables = tables.len();
    let n = num_tables as u16;
    let max_pow2 = 1u16.checked_shl(15 - n.leading_zeros()).unwrap_or(1);
    let search_range = max_pow2.saturating_mul(16);
    let entry_selector = 15u16.saturating_sub(n.leading_zeros() as u16);
    let range_shift = n.saturating_mul(16).saturating_sub(search_range);

    let records_end = SFNT_HEADER_LEN
        .checked_add(
            num_tables
                .checked_mul(SFNT_RECORD_LEN)
                .ok_or(FontDecodeError::MalformedHeader("SFNT records overflow"))?,
        )
        .ok_or(FontDecodeError::MalformedHeader("SFNT offset overflow"))?;

    let mut total_bytes = records_end;
    for t in &tables {
        total_bytes = total_bytes
            .checked_add((t.data.len() + 3) & !3)
            .ok_or(FontDecodeError::TooLarge)?;
    }
    if total_bytes > MAX_DECODED_BYTES {
        return Err(FontDecodeError::TooLarge);
    }

    let mut out = Vec::with_capacity(total_bytes);
    out.extend_from_slice(&flavor.to_be_bytes());
    out.extend_from_slice(&n.to_be_bytes());
    out.extend_from_slice(&search_range.to_be_bytes());
    out.extend_from_slice(&entry_selector.to_be_bytes());
    out.extend_from_slice(&range_shift.to_be_bytes());

    let mut data_offset = records_end;
    let mut head_file_offset: Option<usize> = None;
    for t in &tables {
        let is_head = t.tag == *b"head";
        if is_head {
            head_file_offset = Some(data_offset);
        }
        let checksum = table_checksum(&t.data, is_head);
        let offset_u32 = u32::try_from(data_offset).map_err(|_| FontDecodeError::TooLarge)?;
        let len_u32 = u32::try_from(t.data.len()).map_err(|_| FontDecodeError::TooLarge)?;
        out.extend_from_slice(&t.tag);
        out.extend_from_slice(&checksum.to_be_bytes());
        out.extend_from_slice(&offset_u32.to_be_bytes());
        out.extend_from_slice(&len_u32.to_be_bytes());
        data_offset = data_offset
            .checked_add((t.data.len() + 3) & !3)
            .ok_or(FontDecodeError::TooLarge)?;
    }

    for t in &tables {
        out.extend_from_slice(&t.data);
        let pad = (4 - (t.data.len() & 3)) & 3;
        out.resize(out.len() + pad, 0);
    }

    if let Some(head_off) = head_file_offset
        && head_off + 12 <= out.len()
    {
        out[head_off + 8..head_off + 12].copy_from_slice(&[0, 0, 0, 0]);
        let whole_sum = table_checksum(&out, false);
        let adj = 0xB1B0_AFBAu32.wrapping_sub(whole_sum);
        out[head_off + 8..head_off + 12].copy_from_slice(&adj.to_be_bytes());
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use skrifa::MetadataProvider;

    use super::*;
    use crate::font_decode::decode_web_font;
    use crate::fonts::resolve_bundled_orlo_font;

    fn encode_uint_base128(mut val: u32, out: &mut Vec<u8>) {
        if val == 0 {
            out.push(0);
            return;
        }
        let mut tmp = [0u8; 5];
        let mut len = 0usize;
        while val > 0 {
            tmp[len] = (val & 0x7F) as u8;
            val >>= 7;
            len += 1;
        }
        for i in (0..len).rev() {
            let mut b = tmp[i];
            if i > 0 {
                b |= 0x80;
            }
            out.push(b);
        }
    }

    fn known_tag_index(tag: &[u8; 4]) -> Option<u8> {
        KNOWN_TABLE_TAGS
            .iter()
            .position(|t| *t == tag)
            .map(|i| i as u8)
    }

    fn compress_brotli(raw: &[u8]) -> Vec<u8> {
        let mut comp = Vec::new();
        {
            let mut w = brotli::CompressorWriter::new(&mut comp, 4096, 1, 20);
            let _ = w.write_all(raw);
        }
        comp
    }

    type Woff2DirEntry = (u8, Option<[u8; 4]>, u32, Option<u32>);

    fn build_woff2_header_and_body(
        flavor: u32,
        total_sfnt_size: u32,
        dir_entries: &[Woff2DirEntry],
        raw_stream: &[u8],
    ) -> Vec<u8> {
        let comp = compress_brotli(raw_stream);
        let mut dir = Vec::new();
        for &(flags, custom_tag, orig_len, xform_len) in dir_entries {
            dir.push(flags);
            if let Some(tag) = custom_tag {
                dir.extend_from_slice(&tag);
            }
            encode_uint_base128(orig_len, &mut dir);
            if let Some(xl) = xform_len {
                encode_uint_base128(xl, &mut dir);
            }
        }
        let total_len = (WOFF2_HEADER_LEN + dir.len() + comp.len()) as u32;
        let mut out = Vec::with_capacity(total_len as usize);
        out.extend_from_slice(b"wOF2");
        out.extend_from_slice(&flavor.to_be_bytes());
        out.extend_from_slice(&total_len.to_be_bytes());
        out.extend_from_slice(&(dir_entries.len() as u16).to_be_bytes());
        out.extend_from_slice(&0u16.to_be_bytes());
        out.extend_from_slice(&total_sfnt_size.to_be_bytes());
        out.extend_from_slice(&(comp.len() as u32).to_be_bytes());
        out.extend_from_slice(&1u16.to_be_bytes());
        out.extend_from_slice(&0u16.to_be_bytes());
        out.extend_from_slice(&[0u8; 20]);
        out.extend_from_slice(&dir);
        out.extend_from_slice(&comp);
        out
    }

    fn build_passthrough_woff2_from_sfnt(sfnt: &[u8]) -> Vec<u8> {
        let flavor = u32::from_be_bytes([sfnt[0], sfnt[1], sfnt[2], sfnt[3]]);
        let num_tables = u16::from_be_bytes([sfnt[4], sfnt[5]]) as usize;
        let mut dir = Vec::with_capacity(num_tables);
        let mut stream = Vec::new();
        for i in 0..num_tables {
            let base = SFNT_HEADER_LEN + i * SFNT_RECORD_LEN;
            let tag = [sfnt[base], sfnt[base + 1], sfnt[base + 2], sfnt[base + 3]];
            let offset = u32::from_be_bytes([
                sfnt[base + 8],
                sfnt[base + 9],
                sfnt[base + 10],
                sfnt[base + 11],
            ]) as usize;
            let len = u32::from_be_bytes([
                sfnt[base + 12],
                sfnt[base + 13],
                sfnt[base + 14],
                sfnt[base + 15],
            ]);
            let is_glyf_or_loca = tag == *b"glyf" || tag == *b"loca";
            let xform_ver = u8::from(is_glyf_or_loca) * 3;
            let (flags, custom) = match known_tag_index(&tag) {
                Some(idx) => ((xform_ver << 6) | idx, None),
                None => ((xform_ver << 6) | WOFF2_KNOWN_TAGS as u8, Some(tag)),
            };
            dir.push((flags, custom, len, None));
            stream.extend_from_slice(&sfnt[offset..offset + len as usize]);
        }
        build_woff2_header_and_body(flavor, sfnt.len() as u32, &dir, &stream)
    }

    #[test]
    fn woff2_passthrough_round_trip_decodes_orlo_font() {
        let orlo = resolve_bundled_orlo_font(None, 400, false);
        let woff2 = build_passthrough_woff2_from_sfnt(orlo);
        let decoded = decode_web_font(&woff2);
        assert!(decoded.is_ok(), "WOFF2 decode failed: {decoded:?}");
        let sfnt = decoded.unwrap_or_default();
        let font = FontRef::new(&sfnt);
        assert!(font.is_ok(), "reconstructed SFNT invalid");
        if let Ok(f) = font {
            assert!(f.charmap().map('A').is_some());
        }
    }

    #[test]
    fn woff2_transformed_glyf_loca_and_hmtx_decode_to_valid_sfnt() {
        let orlo = resolve_bundled_orlo_font(None, 400, false);
        let flavor = u32::from_be_bytes([orlo[0], orlo[1], orlo[2], orlo[3]]);
        let num_tables = u16::from_be_bytes([orlo[4], orlo[5]]) as usize;

        let mut dir = Vec::new();
        let mut stream = Vec::new();

        // Build a synthetic transformed glyf with 2 glyphs (empty .notdef + 1 simple triangle).
        // Triplet flags: 0x00 = off? No, bit 7 == 0 means on-curve!
        // Use val = 124 (4-byte dx,dy): v=0 (-dx,-dy), v=3 (+dx,+dy).
        let n_contour_stream = [0u8, 0, 0, 1]; // glyph 0: 0 contours, glyph 1: 1 contour
        let n_points_stream = [3u8]; // 3 points
        let flag_stream = [127u8, 127, 127]; // 3 on-curve points, +dx,+dy
        // p0: (10, 0), p1: (+90, +100), p2: (+100, -100) -> wait keep unsigned deltas:
        let mut glyph_stream = Vec::new();
        glyph_stream.extend_from_slice(&[0x00, 10, 0x00, 0]);
        glyph_stream.extend_from_slice(&[0x00, 90, 0x00, 100]);
        glyph_stream.extend_from_slice(&[0x00, 100, 0x00, 0]);
        glyph_stream.push(0); // instruction_len = 0
        let bbox_stream = [0u8; 4]; // bitmap for 2 glyphs (no explicit bboxes)

        let mut glyf_xform = Vec::new();
        glyf_xform.extend_from_slice(&0u16.to_be_bytes()); // reserved
        glyf_xform.extend_from_slice(&0u16.to_be_bytes()); // option_flags
        glyf_xform.extend_from_slice(&2u16.to_be_bytes()); // num_glyphs
        glyf_xform.extend_from_slice(&1u16.to_be_bytes()); // long loca
        glyf_xform.extend_from_slice(&(n_contour_stream.len() as u32).to_be_bytes());
        glyf_xform.extend_from_slice(&(n_points_stream.len() as u32).to_be_bytes());
        glyf_xform.extend_from_slice(&(flag_stream.len() as u32).to_be_bytes());
        glyf_xform.extend_from_slice(&(glyph_stream.len() as u32).to_be_bytes());
        glyf_xform.extend_from_slice(&0u32.to_be_bytes()); // composite
        glyf_xform.extend_from_slice(&(bbox_stream.len() as u32).to_be_bytes());
        glyf_xform.extend_from_slice(&0u32.to_be_bytes()); // instructions
        glyf_xform.extend_from_slice(&n_contour_stream);
        glyf_xform.extend_from_slice(&n_points_stream);
        glyf_xform.extend_from_slice(&flag_stream);
        glyf_xform.extend_from_slice(&glyph_stream);
        glyf_xform.extend_from_slice(&bbox_stream);

        // Build matching minimal head/hhea/maxp/hmtx(v1) tables so FontRef::new succeeds.
        for i in 0..num_tables {
            let base = SFNT_HEADER_LEN + i * SFNT_RECORD_LEN;
            let tag = [orlo[base], orlo[base + 1], orlo[base + 2], orlo[base + 3]];
            let offset = u32::from_be_bytes([
                orlo[base + 8],
                orlo[base + 9],
                orlo[base + 10],
                orlo[base + 11],
            ]) as usize;
            let len = u32::from_be_bytes([
                orlo[base + 12],
                orlo[base + 13],
                orlo[base + 14],
                orlo[base + 15],
            ]) as usize;
            match &tag {
                b"glyf" => {
                    let idx = known_tag_index(&tag).unwrap_or(10);
                    dir.push((idx, None, 128, Some(glyf_xform.len() as u32)));
                    stream.extend_from_slice(&glyf_xform);
                }
                b"loca" => {
                    let idx = known_tag_index(&tag).unwrap_or(11);
                    dir.push((idx, None, 12, Some(0)));
                }
                b"maxp" => {
                    let mut raw = orlo[offset..offset + len].to_vec();
                    raw[4..6].copy_from_slice(&2u16.to_be_bytes());
                    let idx = known_tag_index(&tag).unwrap_or(4);
                    dir.push((idx, None, raw.len() as u32, None));
                    stream.extend_from_slice(&raw);
                }
                b"hhea" => {
                    let mut raw = orlo[offset..offset + len].to_vec();
                    raw[34..36].copy_from_slice(&2u16.to_be_bytes());
                    let idx = known_tag_index(&tag).unwrap_or(2);
                    dir.push((idx, None, raw.len() as u32, None));
                    stream.extend_from_slice(&raw);
                }
                b"hmtx" => {
                    // Transform version 1, omit proportional LSBs (derived from glyf x_min).
                    let hmtx_xform = [0x01u8, 0x01, 0xF4, 0x02, 0x58];
                    let idx = known_tag_index(&tag).unwrap_or(3);
                    dir.push(((1 << 6) | idx, None, 8, Some(hmtx_xform.len() as u32)));
                    stream.extend_from_slice(&hmtx_xform);
                }
                b"head" => {
                    let mut raw = orlo[offset..offset + len].to_vec();
                    raw[50..52].copy_from_slice(&1u16.to_be_bytes()); // long loca
                    let idx = known_tag_index(&tag).unwrap_or(1);
                    dir.push((idx, None, raw.len() as u32, None));
                    stream.extend_from_slice(&raw);
                }
                _ => {}
            }
        }

        let woff2 = build_woff2_header_and_body(flavor, 4096, &dir, &stream);
        let decoded = decode_web_font(&woff2);
        assert!(
            decoded.is_ok(),
            "transformed WOFF2 decode failed: {decoded:?}"
        );
        if let Ok(sfnt) = decoded {
            assert!(FontRef::new(&sfnt).is_ok());
        }
    }

    #[test]
    fn woff2_triplet_2d_sign_bits_match_spec_for_mixed_quadrants() {
        // W3C WOFF2 §5.2: bit 0 is dx sign, bit 1 is dy sign:
        // offset +0 = (-, -), +1 = (+, -), +2 = (-, +), +3 = (+, +).
        let cases: &[(u8, &[u8], (i32, i32))] = &[
            // 20..84 (1-byte 2D): dx = 1 + 0 + 2 = 3, dy = 1 + 0 + 5 = 6
            (20, &[0x25], (-3, -6)),
            (21, &[0x25], (3, -6)),
            (22, &[0x25], (-3, 6)),
            (23, &[0x25], (3, 6)),
            // 84..120 (2-byte 2D): dx = 1 + 10 = 11, dy = 1 + 20 = 21
            (84, &[10, 20], (-11, -21)),
            (85, &[10, 20], (11, -21)),
            (86, &[10, 20], (-11, 21)),
            (87, &[10, 20], (11, 21)),
            // 120..124 (3-byte 2D): dx = 0x123 = 291, dy = 0x456 = 1110
            (120, &[0x12, 0x34, 0x56], (-291, -1110)),
            (121, &[0x12, 0x34, 0x56], (291, -1110)),
            (122, &[0x12, 0x34, 0x56], (-291, 1110)),
            (123, &[0x12, 0x34, 0x56], (291, 1110)),
            // 124..128 (4-byte 2D): dx = 300, dy = 400
            (124, &[0x01, 0x2C, 0x01, 0x90], (-300, -400)),
            (125, &[0x01, 0x2C, 0x01, 0x90], (300, -400)),
            (126, &[0x01, 0x2C, 0x01, 0x90], (-300, 400)),
            (127, &[0x01, 0x2C, 0x01, 0x90], (300, 400)),
        ];
        for &(flag, payload, expected) in cases {
            let mut cur = ByteCursor::new(payload);
            let got = read_triplet(flag, &mut cur).expect("decode triplet");
            assert_eq!(got, expected, "flag={flag}");
        }

        // Verify simple glyph bbox reflects cumulative (+, -) and (-, +) deltas.
        // p0: (100, -50) via val=125 (+100, -50)
        // p1: (-20, 150) via val=126 (-120, +200) -> cur = (-20, 150)
        // p2: (0, 0) via val=125 (+20, -150) -> cur = (0, 0)
        let mut n_points = ByteCursor::new(&[3u8]);
        let mut flags = ByteCursor::new(&[125u8, 126, 125]);
        let mut glyph_bytes = Vec::new();
        glyph_bytes.extend_from_slice(&[0x00, 100, 0x00, 50]);
        glyph_bytes.extend_from_slice(&[0x00, 120, 0x00, 200]);
        glyph_bytes.extend_from_slice(&[0x00, 20, 0x00, 150]);
        glyph_bytes.push(0); // instruction_len = 0
        let mut glyph_stream = ByteCursor::new(&glyph_bytes);
        let mut bbox = ByteCursor::new(&[]);
        let mut instructions = ByteCursor::new(&[]);
        let mut out = Vec::new();
        let x_min = decode_simple_glyph(
            1,
            false,
            &mut n_points,
            &mut flags,
            &mut glyph_stream,
            &mut bbox,
            &mut instructions,
            &mut out,
        )
        .expect("decode simple glyph");
        assert_eq!(x_min, -20);
        let decoded_x_min = i16::from_be_bytes([out[2], out[3]]);
        let decoded_y_min = i16::from_be_bytes([out[4], out[5]]);
        let decoded_x_max = i16::from_be_bytes([out[6], out[7]]);
        let decoded_y_max = i16::from_be_bytes([out[8], out[9]]);
        assert_eq!((decoded_x_min, decoded_y_min), (-20, -50));
        assert_eq!((decoded_x_max, decoded_y_max), (100, 150));
    }
}
