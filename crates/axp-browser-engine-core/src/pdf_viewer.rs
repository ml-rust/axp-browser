//! Native in-page PDF parser and HTML viewer generator.
//!
//! Safely extracts document version, page count, `/MediaBox` dimensions, and
//! searchable `Tj`/`TJ` text operators from PDF byte streams under strict size
//! and page limits, then renders a self-contained HTML5 viewer document so
//! `Find-in-Page` and regular layout/capture work without external plugins.

use std::fmt::Write as _;

use crate::error::CoreEngineError;

/// Maximum PDF document payload accepted in bytes (32 MiB).
pub const MAX_PDF_BYTES: usize = 32 * 1024 * 1024;
/// Maximum number of pages extracted from a PDF document.
pub const MAX_PDF_PAGES: usize = 512;

const DEFAULT_PAGE_WIDTH_PT: f32 = 612.0;
const DEFAULT_PAGE_HEIGHT_PT: f32 = 792.0;

/// Metadata and extracted searchable text for a single PDF page.
#[derive(Debug, Clone, PartialEq)]
pub struct PdfPageSummary {
    /// 1-based page number.
    pub page_number: usize,
    /// Page width in PDF points (1/72 inch).
    pub width_pt: f32,
    /// Page height in PDF points (1/72 inch).
    pub height_pt: f32,
    /// Extracted searchable text operators for this page.
    pub text: String,
}

/// Summary extracted from a PDF document for native in-page rendering.
#[derive(Debug, Clone, PartialEq)]
pub struct PdfDocumentSummary {
    /// PDF header version string (for example `"1.4"`).
    pub version: String,
    /// Total page count reported by `/Count` or inferred from page objects.
    pub page_count: usize,
    /// Per-page summaries in document order.
    pub pages: Vec<PdfPageSummary>,
}

/// Return `true` when `bytes` begins with a PDF magic header (`%PDF-`).
#[must_use]
pub fn is_pdf_bytes(bytes: &[u8]) -> bool {
    bytes.starts_with(b"%PDF-")
}

/// Parse a PDF byte slice into a [`PdfDocumentSummary`] under strict bounds.
pub fn parse_pdf_document(bytes: &[u8]) -> Result<PdfDocumentSummary, CoreEngineError> {
    if bytes.len() > MAX_PDF_BYTES {
        return Err(CoreEngineError::Paint(format!(
            "PDF payload {} bytes exceeds MAX_PDF_BYTES ({MAX_PDF_BYTES})",
            bytes.len()
        )));
    }
    if !is_pdf_bytes(bytes) {
        return Err(CoreEngineError::Paint(
            "invalid PDF header: missing %PDF- magic prefix".to_owned(),
        ));
    }

    let version = parse_pdf_version(bytes);
    let media_boxes = extract_media_boxes(bytes);
    let default_box = media_boxes
        .first()
        .copied()
        .unwrap_or((DEFAULT_PAGE_WIDTH_PT, DEFAULT_PAGE_HEIGHT_PT));
    let stream_texts = extract_stream_texts(bytes);
    let declared_count = extract_page_count(bytes);

    let inferred_count = declared_count
        .max(media_boxes.len())
        .max(stream_texts.len())
        .clamp(1, MAX_PDF_PAGES);

    let mut pages = Vec::with_capacity(inferred_count);
    for idx in 0..inferred_count {
        let (width_pt, height_pt) = media_boxes.get(idx).copied().unwrap_or(default_box);
        let text = if idx < stream_texts.len() {
            stream_texts[idx].clone()
        } else {
            String::new()
        };
        pages.push(PdfPageSummary {
            page_number: idx + 1,
            width_pt,
            height_pt,
            text,
        });
    }

    // Fallback: if no `stream..endstream` blocks yielded text, scan whole document.
    if pages.iter().all(|p| p.text.is_empty()) {
        let raw_text = extract_text_operators(bytes);
        if !raw_text.is_empty()
            && let Some(first) = pages.first_mut()
        {
            first.text = raw_text;
        }
    }

    Ok(PdfDocumentSummary {
        version,
        page_count: inferred_count,
        pages,
    })
}

/// Render a self-contained HTML5 viewer document for `summary` with HTML-escaped text.
#[must_use]
pub fn render_pdf_viewer_html(summary: &PdfDocumentSummary, title: &str) -> String {
    let escaped_title = escape_html(title);
    let escaped_version = escape_html(&summary.version);
    let mut html = String::with_capacity(1024 + summary.pages.len() * 256);
    let _ = write!(
        html,
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">\
<title>{escaped_title}</title>\
<style>\
body{{margin:0;background:#1f242c;color:#e6edf3;font-family:sans-serif;}}\
.pdf-header{{background:#161b22;border-bottom:1px solid #30363d;padding:12px 20px;}}\
.pdf-header h1{{margin:0;font-size:16px;font-weight:600;}}\
.pdf-meta{{margin-top:4px;font-size:12px;color:#8b949e;}}\
.pdf-pages{{padding:20px;display:flex;flex-direction:column;gap:16px;}}\
.pdf-page{{background:#ffffff;color:#111827;border-radius:4px;padding:24px;max-width:720px;}}\
.pdf-page-meta{{font-size:11px;color:#6b7280;margin-bottom:12px;}}\
.pdf-text{{margin:0;font-size:14px;line-height:1.5;white-space:pre-wrap;}}\
</style></head><body>\
<header class=\"pdf-header\"><h1>{escaped_title}</h1>\
<div class=\"pdf-meta\">PDF {escaped_version} &middot; {count} page{plural}</div>\
</header><main class=\"pdf-pages\">",
        count = summary.page_count,
        plural = if summary.page_count == 1 { "" } else { "s" },
    );

    for page in &summary.pages {
        let escaped_text = escape_html(&page.text);
        let _ = write!(
            html,
            "<section class=\"pdf-page\" data-page=\"{num}\">\
<div class=\"pdf-page-meta\">Page {num} of {total} &middot; {w:.0}&times;{h:.0} pt</div>\
<p class=\"pdf-text\">{escaped_text}</p></section>",
            num = page.page_number,
            total = summary.page_count,
            w = page.width_pt,
            h = page.height_pt,
        );
    }

    html.push_str("</main></body></html>");
    html
}

fn parse_pdf_version(bytes: &[u8]) -> String {
    let rest = bytes.get(5..).unwrap_or_default();
    let end = rest
        .iter()
        .position(|&b| b == b'\r' || b == b'\n' || b == b' ' || b == b'\t')
        .unwrap_or_else(|| rest.len().min(16));
    let raw = String::from_utf8_lossy(&rest[..end.min(16)]);
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        "1.4".to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn extract_page_count(bytes: &[u8]) -> usize {
    let needle = b"/Count";
    let mut pos = 0usize;
    let mut best = 0usize;
    while let Some(rel) = find_subslice(&bytes[pos..], needle) {
        let start = pos + rel + needle.len();
        if let Some(val) = parse_leading_uint(&bytes[start..]) {
            best = best.max(val.min(MAX_PDF_PAGES));
        }
        pos = start;
    }
    best
}

fn extract_media_boxes(bytes: &[u8]) -> Vec<(f32, f32)> {
    const MAX_MEDIA_BOX_WINDOW: usize = 256;
    let needle = b"/MediaBox";
    let mut pos = 0usize;
    let mut boxes = Vec::new();
    while let Some(rel) = find_subslice(&bytes[pos..], needle) {
        if boxes.len() >= MAX_PDF_PAGES {
            break;
        }
        let start = pos + rel + needle.len();
        let mut next_pos = start;
        if let Some(open) = find_subslice(&bytes[start..], b"[") {
            let arr_start = start + open + 1;
            let search_end = arr_start
                .saturating_add(MAX_MEDIA_BOX_WINDOW)
                .min(bytes.len());
            if let Some(close) = find_subslice(&bytes[arr_start..search_end], b"]") {
                let slice = &bytes[arr_start..arr_start + close];
                let nums: Vec<f32> = String::from_utf8_lossy(slice)
                    .split_whitespace()
                    .filter_map(|t| t.parse::<f32>().ok())
                    .collect();
                if nums.len() >= 4 {
                    let w = (nums[2] - nums[0]).abs();
                    let h = (nums[3] - nums[1]).abs();
                    if w.is_finite() && h.is_finite() && w > 0.0 && h > 0.0 {
                        boxes.push((w, h));
                    }
                }
                next_pos = arr_start + close + 1;
            }
        }
        pos = next_pos;
    }
    boxes
}

fn extract_stream_texts(bytes: &[u8]) -> Vec<String> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    while let Some(rel) = find_subslice(&bytes[pos..], b"stream") {
        let kw_pos = pos + rel;
        let prev_ok = kw_pos == 0 || !bytes[kw_pos - 1].is_ascii_alphanumeric();
        let after_kw = kw_pos + 6;
        let next_ok = matches!(bytes.get(after_kw), Some(b'\r' | b'\n' | b' '));
        if !prev_ok || !next_ok {
            pos = after_kw;
            continue;
        }
        let content_start = match bytes.get(after_kw..after_kw + 2) {
            Some(b"\r\n") => after_kw + 2,
            _ => after_kw.saturating_add(1).min(bytes.len()),
        };
        let Some(end_rel) = find_subslice(&bytes[content_start..], b"endstream") else {
            break;
        };
        let content = &bytes[content_start..content_start + end_rel];
        let text = extract_text_operators(content);
        if !text.is_empty() {
            out.push(text);
            if out.len() >= MAX_PDF_PAGES {
                break;
            }
        }
        pos = content_start + end_rel + 9;
    }
    out
}

fn extract_text_operators(data: &[u8]) -> String {
    let mut chunks: Vec<String> = Vec::new();
    let mut i = 0usize;
    while i < data.len() {
        match data[i] {
            b'(' => {
                let (decoded, next_i) = decode_pdf_literal_string(data, i);
                let after = skip_ws(data, next_i);
                if data.get(after..after + 2) == Some(b"Tj")
                    || data.get(after..after + 2) == Some(b"TJ")
                {
                    let trimmed = decoded.trim();
                    if !trimmed.is_empty() {
                        chunks.push(trimmed.to_owned());
                    }
                    i = after + 2;
                    continue;
                }
                i = next_i;
            }
            b'[' => {
                let (arr_strings, next_i) = decode_pdf_tj_array(data, i);
                let after = skip_ws(data, next_i);
                if data.get(after..after + 2) == Some(b"TJ") && !arr_strings.is_empty() {
                    let joined = arr_strings.join("");
                    let trimmed = joined.trim();
                    if !trimmed.is_empty() {
                        chunks.push(trimmed.to_owned());
                    }
                    i = after + 2;
                    continue;
                }
                i = next_i;
            }
            _ => i += 1,
        }
    }
    chunks.join("\n")
}

fn decode_pdf_literal_string(data: &[u8], start: usize) -> (String, usize) {
    let mut out = String::new();
    let mut i = start.saturating_add(1);
    let mut depth = 1usize;
    while i < data.len() {
        let b = data[i];
        if b == b'\\' {
            i += 1;
            if i >= data.len() {
                break;
            }
            let escaped = data[i];
            match escaped {
                b'n' => out.push('\n'),
                b'r' => out.push('\r'),
                b't' => out.push('\t'),
                b'(' | b')' | b'\\' => out.push(escaped as char),
                _ => out.push(escaped as char),
            }
            i += 1;
            continue;
        }
        if b == b'(' {
            depth += 1;
            out.push('(');
            i += 1;
            continue;
        }
        if b == b')' {
            depth -= 1;
            i += 1;
            if depth == 0 {
                break;
            }
            out.push(')');
            continue;
        }
        if b.is_ascii() {
            out.push(b as char);
        } else {
            out.push(char::from(b));
        }
        i += 1;
    }
    (out, i)
}

fn decode_pdf_tj_array(data: &[u8], start: usize) -> (Vec<String>, usize) {
    let mut parts = Vec::new();
    let mut i = start.saturating_add(1);
    while i < data.len() {
        match data[i] {
            b']' => {
                i += 1;
                break;
            }
            b'(' => {
                let (s, next_i) = decode_pdf_literal_string(data, i);
                parts.push(s);
                i = next_i;
            }
            _ => i += 1,
        }
    }
    (parts, i)
}

fn skip_ws(data: &[u8], mut i: usize) -> usize {
    while i < data.len() && data[i].is_ascii_whitespace() {
        i += 1;
    }
    i
}

fn parse_leading_uint(bytes: &[u8]) -> Option<usize> {
    let start = skip_ws(bytes, 0);
    let mut end = start;
    while end < bytes.len() && bytes[end].is_ascii_digit() {
        end += 1;
    }
    if end == start {
        return None;
    }
    std::str::from_utf8(&bytes[start..end])
        .ok()?
        .parse::<usize>()
        .ok()
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn escape_html(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}
