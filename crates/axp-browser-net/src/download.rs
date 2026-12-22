//! Download detection and `Content-Disposition` / URL filename extraction.

use url::Url;

use crate::transfer::sanitize_filename;

/// Default fallback filename when neither headers nor URL yield a valid name.
const DEFAULT_DOWNLOAD_FILENAME: &str = "download";

/// Determine whether a response should trigger a file download rather than
/// rendering inline.
///
/// Returns `true` when `Content-Disposition` has type `attachment`
/// (case-insensitive), or when `Content-Type` is a non-renderable MIME type
/// (specifically `application/*` excluding `json`, `xml`, `javascript`,
/// `xhtml+xml`, and `wasm`). Returns `false` for inline `text/*`, `image/*`,
/// `audio/*`, and `video/*` responses unless overridden by `attachment`.
#[must_use]
pub fn should_trigger_download(
    content_disposition: Option<&str>,
    content_type: Option<&str>,
) -> bool {
    if let Some(disposition) = content_disposition {
        let kind = disposition.split(';').next().unwrap_or("").trim();
        if kind.eq_ignore_ascii_case("attachment") {
            return true;
        }
    }

    let Some(raw_type) = content_type else {
        return false;
    };
    let media_type = raw_type.split(';').next().unwrap_or("").trim();
    let Some((top, subtype)) = media_type.split_once('/') else {
        return false;
    };
    let top = top.trim();
    let subtype = subtype.trim();

    if top.eq_ignore_ascii_case("text")
        || top.eq_ignore_ascii_case("image")
        || top.eq_ignore_ascii_case("audio")
        || top.eq_ignore_ascii_case("video")
    {
        return false;
    }

    if top.eq_ignore_ascii_case("application") {
        return !is_inline_application_subtype(subtype);
    }

    false
}

fn is_inline_application_subtype(subtype: &str) -> bool {
    subtype.eq_ignore_ascii_case("json")
        || subtype.eq_ignore_ascii_case("xml")
        || subtype.eq_ignore_ascii_case("javascript")
        || subtype.eq_ignore_ascii_case("xhtml+xml")
        || subtype.eq_ignore_ascii_case("wasm")
}

/// Extract a sanitized download filename from `Content-Disposition` or `url`.
///
/// Checks parameters in order:
/// 1. RFC 5987 `filename*=` (percent-decoded UTF-8 after `charset'lang'`)
/// 2. `filename=` (quoted or unquoted)
/// 3. Last non-empty path segment of `url` (percent-decoded)
///
/// Every candidate is passed through [`sanitize_filename`]; if no candidate
/// yields a valid name, returns `"download"`.
#[must_use]
pub fn extract_download_filename(content_disposition: Option<&str>, url: &str) -> String {
    if let Some(disposition) = content_disposition {
        let params = split_header_params(disposition);
        if let Some(name) = extract_filename_star(&params)
            && let Ok(sanitized) = sanitize_filename(&name)
        {
            return sanitized;
        }
        if let Some(name) = extract_filename_param(&params)
            && let Ok(sanitized) = sanitize_filename(&name)
        {
            return sanitized;
        }
    }

    if let Some(segment) = extract_url_path_segment(url)
        && let Ok(sanitized) = sanitize_filename(&segment)
    {
        return sanitized;
    }

    DEFAULT_DOWNLOAD_FILENAME.to_string()
}

fn split_header_params(header: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut start = 0;
    let mut in_quotes = false;
    let mut escaped = false;

    for (idx, ch) in header.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match ch {
            '\\' if in_quotes => escaped = true,
            '"' => in_quotes = !in_quotes,
            ';' if !in_quotes => {
                parts.push(header[start..idx].trim());
                start = idx + 1;
            }
            _ => {}
        }
    }
    parts.push(header[start..].trim());
    parts
}

fn extract_filename_star(params: &[&str]) -> Option<String> {
    for param in params.iter().skip(1) {
        let Some((key, value)) = param.split_once('=') else {
            continue;
        };
        if !key.trim().eq_ignore_ascii_case("filename*") {
            continue;
        }
        let value = value.trim().trim_matches('"');
        let Some((_charset, rest)) = value.split_once('\'') else {
            continue;
        };
        let Some((_lang, encoded)) = rest.split_once('\'') else {
            continue;
        };
        if let Some(decoded) = percent_decode_utf8(encoded) {
            return Some(decoded);
        }
    }
    None
}

fn extract_filename_param(params: &[&str]) -> Option<String> {
    for param in params.iter().skip(1) {
        let Some((key, value)) = param.split_once('=') else {
            continue;
        };
        if !key.trim().eq_ignore_ascii_case("filename") {
            continue;
        }
        let value = value.trim();
        return Some(unquote_param_value(value));
    }
    None
}

fn unquote_param_value(value: &str) -> String {
    if let Some(inner) = value.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
        let mut out = String::with_capacity(inner.len());
        let mut escaped = false;
        for ch in inner.chars() {
            if escaped {
                out.push(ch);
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else {
                out.push(ch);
            }
        }
        return out;
    }
    value.to_string()
}

fn extract_url_path_segment(url: &str) -> Option<String> {
    let segment = if let Ok(parsed) = Url::parse(url) {
        parsed
            .path_segments()
            .and_then(|segments| segments.rev().find(|s| !s.is_empty()))
            .map(str::to_string)?
    } else {
        let without_fragment = url.split('#').next().unwrap_or(url);
        let path = without_fragment
            .split('?')
            .next()
            .unwrap_or(without_fragment);
        path.rsplit('/').find(|s| !s.is_empty())?.to_string()
    };
    percent_decode_utf8(&segment).or(Some(segment))
}

fn percent_decode_utf8(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut idx = 0;

    while idx < bytes.len() {
        if bytes[idx] == b'%' && idx + 2 < bytes.len() {
            let hi = hex_nibble(bytes[idx + 1]);
            let lo = hex_nibble(bytes[idx + 2]);
            if let (Some(h), Some(l)) = (hi, lo) {
                out.push((h << 4) | l);
                idx += 3;
                continue;
            }
        }
        out.push(bytes[idx]);
        idx += 1;
    }

    String::from_utf8(out).ok()
}

fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_trigger_download_on_attachment_disposition() {
        assert!(should_trigger_download(
            Some("attachment; filename=\"report.pdf\""),
            Some("text/html")
        ));
        assert!(should_trigger_download(
            Some("ATTACHMENT"),
            Some("image/png")
        ));
        assert!(should_trigger_download(Some("attachment"), None));
    }

    #[test]
    fn should_not_trigger_download_for_inline_media_or_web_types() {
        assert!(!should_trigger_download(None, None));
        assert!(!should_trigger_download(
            Some("inline"),
            Some("text/html; charset=utf-8")
        ));
        assert!(!should_trigger_download(None, Some("text/plain")));
        assert!(!should_trigger_download(None, Some("image/webp")));
        assert!(!should_trigger_download(None, Some("audio/mpeg")));
        assert!(!should_trigger_download(None, Some("video/mp4")));
        assert!(!should_trigger_download(None, Some("application/json")));
        assert!(!should_trigger_download(None, Some("application/xml")));
        assert!(!should_trigger_download(
            None,
            Some("application/javascript")
        ));
        assert!(!should_trigger_download(
            None,
            Some("application/xhtml+xml")
        ));
        assert!(!should_trigger_download(None, Some("application/wasm")));
    }

    #[test]
    fn should_trigger_download_for_non_renderable_application_types() {
        assert!(should_trigger_download(
            None,
            Some("application/octet-stream")
        ));
        assert!(should_trigger_download(
            Some("inline"),
            Some("application/zip")
        ));
        assert!(should_trigger_download(
            None,
            Some("application/x-msdownload")
        ));
        assert!(should_trigger_download(None, Some("application/pdf")));
    }

    #[test]
    fn extract_filename_prefers_rfc5987_over_plain_filename() {
        let header =
            "attachment; filename=\"fallback.txt\"; filename*=UTF-8'en'report%20%E2%9C%93.pdf";
        assert_eq!(
            extract_download_filename(Some(header), "https://example.com/other.bin"),
            "report ✓.pdf"
        );
    }

    #[test]
    fn extract_filename_parses_quoted_and_unquoted_filename() {
        assert_eq!(
            extract_download_filename(
                Some("attachment; filename=\"a;b\\\"c.txt\""),
                "https://example.com/file"
            ),
            "a;b\"c.txt"
        );
        assert_eq!(
            extract_download_filename(
                Some("attachment; filename=archive.tar.gz"),
                "https://example.com/file"
            ),
            "archive.tar.gz"
        );
    }

    #[test]
    fn extract_filename_falls_back_to_url_then_default() {
        assert_eq!(
            extract_download_filename(None, "https://example.com/dl/my%20file.zip?sig=1#top"),
            "my file.zip"
        );
        assert_eq!(
            extract_download_filename(None, "https://example.com/"),
            "download"
        );
        assert_eq!(extract_download_filename(None, ""), "download");
    }

    #[test]
    fn extract_filename_sanitizes_output() {
        assert_eq!(
            extract_download_filename(
                Some("attachment; filename=\"CON.txt\""),
                "https://example.com/file"
            ),
            "_CON.txt"
        );
        assert_eq!(
            extract_download_filename(
                Some("attachment; filename=\"../../etc/passwd\""),
                "https://example.com/file"
            ),
            "passwd"
        );
        assert_eq!(
            extract_download_filename(Some("attachment; filename=\"...\""), "https://example.com/"),
            "download"
        );
    }
}
