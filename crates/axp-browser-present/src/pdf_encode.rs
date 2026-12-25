//! Pure-Rust single-page PDF 1.4 encoder for redacted RGBA8 viewport frames.

use std::io::Write;

use flate2::Compression;
use flate2::write::ZlibEncoder;

/// Encode a redacted RGBA8 frame into a valid single-page PDF 1.4 document with
/// a FlateDecode RGB image XObject.
pub fn encode_rgba_pdf(width: u32, height: u32, rgba: &[u8]) -> Result<Vec<u8>, String> {
    if width == 0 || height == 0 {
        return Err("capture frame dimensions must be >= 1".to_owned());
    }
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|px| px.checked_mul(4))
        .ok_or_else(|| "capture frame byte size overflow".to_owned())?;
    if rgba.len() != expected {
        return Err(format!(
            "RGBA buffer size mismatch: expected {expected} bytes, got {}",
            rgba.len()
        ));
    }

    let rgb_len = (rgba.len() / 4).saturating_mul(3);
    let mut rgb = Vec::with_capacity(rgb_len);
    for px in rgba.as_chunks::<4>().0 {
        rgb.push(px[0]);
        rgb.push(px[1]);
        rgb.push(px[2]);
    }
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::fast());
    encoder
        .write_all(&rgb)
        .map_err(|err| format!("pdf zlib write failed: {err}"))?;
    let compressed = encoder
        .finish()
        .map_err(|err| format!("pdf zlib finish failed: {err}"))?;

    let content = format!("q\n{width} 0 0 {height} 0 0 cm\n/Im0 Do\nQ\n");
    let mut out = Vec::with_capacity(compressed.len().saturating_add(1024));
    out.extend_from_slice(b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n");

    let mut offsets: Vec<usize> = Vec::with_capacity(6);
    offsets.push(0); // object 0 (free)

    offsets.push(out.len());
    out.extend_from_slice(b"1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n");

    offsets.push(out.len());
    out.extend_from_slice(b"2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n");

    offsets.push(out.len());
    let page_obj = format!(
        "3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {width} {height}] /Resources << /XObject << /Im0 5 0 R >> >> /Contents 4 0 R >>\nendobj\n"
    );
    out.extend_from_slice(page_obj.as_bytes());

    offsets.push(out.len());
    let content_header = format!("4 0 obj\n<< /Length {} >>\nstream\n", content.len());
    out.extend_from_slice(content_header.as_bytes());
    out.extend_from_slice(content.as_bytes());
    out.extend_from_slice(b"endstream\nendobj\n");

    offsets.push(out.len());
    let img_header = format!(
        "5 0 obj\n<< /Type /XObject /Subtype /Image /Width {width} /Height {height} /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /FlateDecode /Length {} >>\nstream\n",
        compressed.len()
    );
    out.extend_from_slice(img_header.as_bytes());
    out.extend_from_slice(&compressed);
    out.extend_from_slice(b"\nendstream\nendobj\n");

    let xref_offset = out.len();
    let obj_count = offsets.len();
    let xref_header = format!("xref\n0 {obj_count}\n0000000000 65535 f \n");
    out.extend_from_slice(xref_header.as_bytes());
    for offset in offsets.iter().skip(1) {
        let line = format!("{offset:010} 00000 n \n");
        out.extend_from_slice(line.as_bytes());
    }
    let trailer =
        format!("trailer\n<< /Size {obj_count} /Root 1 0 R >>\nstartxref\n{xref_offset}\n%%EOF\n");
    out.extend_from_slice(trailer.as_bytes());
    Ok(out)
}
