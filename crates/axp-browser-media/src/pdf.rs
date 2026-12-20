//! Pure-Rust PDF 1.4 single-page raster image exporter.

use crate::error::MediaError;

/// Encode an RGBA8 image into a self-contained single-page PDF 1.4 document.
///
/// Alpha is composited over a solid white background before embedding as an uncompressed
/// `/DeviceRGB` image XObject. Special characters in `title` are escaped for PDF literal strings.
pub fn encode_rgba_to_pdf(
    width: u32,
    height: u32,
    rgba: &[u8],
    title: &str,
) -> Result<Vec<u8>, MediaError> {
    if width == 0 || height == 0 {
        return Err(MediaError::InvalidDimensions { width, height });
    }
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|px| px.checked_mul(4))
        .ok_or(MediaError::InvalidDimensions { width, height })?;
    if rgba.len() != expected {
        return Err(MediaError::InvalidBufferSize {
            expected,
            actual: rgba.len(),
        });
    }

    let rgb = rgba_to_rgb_on_white(rgba);
    let content = format!("q\n{width} 0 0 {height} 0 0 cm\n/Im0 Do\nQ\n");
    let escaped_title = escape_pdf_string(title);

    let mut out = Vec::with_capacity(rgb.len() + 1024);
    out.extend_from_slice(b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n");

    let mut offsets = Vec::with_capacity(6);

    // 1: Catalog
    push_object(&mut out, &mut offsets, 1, |buf| {
        buf.extend_from_slice(b"<< /Type /Catalog /Pages 2 0 R >>\n");
    });
    // 2: Pages
    push_object(&mut out, &mut offsets, 2, |buf| {
        buf.extend_from_slice(b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>\n");
    });
    // 3: Page
    push_object(&mut out, &mut offsets, 3, |buf| {
        let obj = format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {width} {height}] \
             /Resources << /XObject << /Im0 4 0 R >> >> /Contents 5 0 R >>\n"
        );
        buf.extend_from_slice(obj.as_bytes());
    });
    // 4: Image XObject
    push_object(&mut out, &mut offsets, 4, |buf| {
        let header = format!(
            "<< /Type /XObject /Subtype /Image /Width {width} /Height {height} \
             /ColorSpace /DeviceRGB /BitsPerComponent 8 /Length {} >>\nstream\n",
            rgb.len()
        );
        buf.extend_from_slice(header.as_bytes());
        buf.extend_from_slice(&rgb);
        buf.extend_from_slice(b"\nendstream\n");
    });
    // 5: Content stream
    push_object(&mut out, &mut offsets, 5, |buf| {
        let header = format!("<< /Length {} >>\nstream\n", content.len());
        buf.extend_from_slice(header.as_bytes());
        buf.extend_from_slice(content.as_bytes());
        buf.extend_from_slice(b"endstream\n");
    });
    // 6: Document Info
    push_object(&mut out, &mut offsets, 6, |buf| {
        let info = format!("<< /Title ({escaped_title}) /Producer (axp-browser) >>\n");
        buf.extend_from_slice(info.as_bytes());
    });

    let xref_offset = out.len();
    let total_objects = offsets.len() + 1;
    out.extend_from_slice(format!("xref\n0 {total_objects}\n").as_bytes());
    out.extend_from_slice(b"0000000000 65535 f \n");
    for offset in offsets {
        out.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    let trailer = format!(
        "trailer\n<< /Size {total_objects} /Root 1 0 R /Info 6 0 R >>\n\
         startxref\n{xref_offset}\n%%EOF\n"
    );
    out.extend_from_slice(trailer.as_bytes());
    Ok(out)
}

fn push_object(
    out: &mut Vec<u8>,
    offsets: &mut Vec<usize>,
    obj_num: usize,
    write_body: impl FnOnce(&mut Vec<u8>),
) {
    offsets.push(out.len());
    out.extend_from_slice(format!("{obj_num} 0 obj\n").as_bytes());
    write_body(out);
    out.extend_from_slice(b"endobj\n");
}

fn rgba_to_rgb_on_white(rgba: &[u8]) -> Vec<u8> {
    let mut rgb = Vec::with_capacity((rgba.len() / 4) * 3);
    for px in rgba.as_chunks::<4>().0 {
        let a = u32::from(px[3]);
        let inv = 255 - a;
        let r = ((u32::from(px[0]) * a + 255 * inv + 127) / 255) as u8;
        let g = ((u32::from(px[1]) * a + 255 * inv + 127) / 255) as u8;
        let b = ((u32::from(px[2]) * a + 255 * inv + 127) / 255) as u8;
        rgb.push(r);
        rgb.push(g);
        rgb.push(b);
    }
    rgb
}

fn escape_pdf_string(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '(' => out.push_str("\\("),
            ')' => out.push_str("\\)"),
            '\r' | '\n' => out.push(' '),
            c if c.is_ascii() && !c.is_ascii_control() => out.push(c),
            _ => out.push('?'),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_valid_pdf_1_4_with_accurate_xref() -> Result<(), MediaError> {
        let rgba = [
            255, 0, 0, 255, // red
            0, 255, 0, 128, // semi-transparent green over white
        ];
        let pdf = encode_rgba_to_pdf(2, 1, &rgba, "Test (Page) \\ 1")?;
        let text = String::from_utf8_lossy(&pdf);
        assert!(pdf.starts_with(b"%PDF-1.4\n"));
        assert!(pdf.ends_with(b"%%EOF\n"));
        assert!(text.contains("/Subtype /Image"));
        assert!(text.contains("/ColorSpace /DeviceRGB"));
        assert!(text.contains("/Title (Test \\(Page\\) \\\\ 1)"));

        // Verify startxref points directly at "xref\n".
        let marker = b"startxref\n";
        let pos = text
            .rfind("startxref\n")
            .ok_or_else(|| MediaError::Encoding("missing startxref".to_owned()))?;
        let tail = &text[pos + marker.len()..];
        let xref_offset: usize = tail
            .lines()
            .next()
            .ok_or_else(|| MediaError::Encoding("missing xref offset".to_owned()))?
            .parse()
            .map_err(|_| MediaError::Encoding("bad xref offset".to_owned()))?;
        assert!(pdf[xref_offset..].starts_with(b"xref\n"));
        Ok(())
    }

    #[test]
    fn rejects_invalid_pdf_inputs() {
        assert_eq!(
            encode_rgba_to_pdf(0, 10, &[], "t"),
            Err(MediaError::InvalidDimensions {
                width: 0,
                height: 10,
            })
        );
        assert_eq!(
            encode_rgba_to_pdf(2, 2, &[0_u8; 8], "t"),
            Err(MediaError::InvalidBufferSize {
                expected: 16,
                actual: 8,
            })
        );
    }
}
