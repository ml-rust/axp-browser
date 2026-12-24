//! RFC 2397 / Fetch spec `data:` URL decoding for inline scripts, fetches, and workers.

use crate::js::backend::JsFetchResponse;

/// Maximum decoded size accepted for inline `<script src="data:...">` payloads.
pub(crate) const MAX_INLINE_DATA_SCRIPT_BYTES: usize = 4 * 1024 * 1024;

/// Decode a `data:` script URL into UTF-8 source text, bounded by [`MAX_INLINE_DATA_SCRIPT_BYTES`].
pub(crate) fn decode_data_url_script(raw_url: &str) -> Option<String> {
    let resp = decode_data_url(raw_url.trim(), MAX_INLINE_DATA_SCRIPT_BYTES)?;
    Some(String::from_utf8_lossy(&resp.body_bytes).into_owned())
}

/// Decode a `data:` URL into a synthetic [`JsFetchResponse`] bounded by `max_bytes`.
///
/// Percent-decodes the payload before optional forgiving base64 decoding per the
/// Fetch Data URL processing model.
pub(crate) fn decode_data_url(raw_url: &str, max_bytes: usize) -> Option<JsFetchResponse> {
    if !raw_url
        .get(..5)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("data:"))
    {
        return None;
    }
    let rest = raw_url.get(5..)?;
    let (meta, payload) = rest.split_once(',')?;
    let mut is_base64 = false;
    let mut mime_parts = Vec::new();
    for part in meta.split(';') {
        let trimmed = part.trim();
        if trimmed.eq_ignore_ascii_case("base64") {
            is_base64 = true;
        } else if !trimmed.is_empty() {
            mime_parts.push(trimmed);
        }
    }
    let content_type = if mime_parts.is_empty() {
        "text/plain;charset=US-ASCII".to_owned()
    } else {
        mime_parts.join(";")
    };
    let decoded_payload = percent_decode(payload);
    let bytes = if is_base64 {
        decode_base64_bytes(&decoded_payload)?
    } else {
        decoded_payload
    };
    if bytes.len() > max_bytes {
        return None;
    }
    Some(JsFetchResponse {
        status: 200,
        url: raw_url.to_owned(),
        headers: vec![("content-type".to_owned(), content_type)],
        body_bytes: std::sync::Arc::new(bytes),
        timed_out: false,
    })
}

fn percent_decode(input: &str) -> Vec<u8> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut idx = 0usize;
    while idx < bytes.len() {
        if bytes[idx] == b'%'
            && idx + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (
                (bytes[idx + 1] as char).to_digit(16),
                (bytes[idx + 2] as char).to_digit(16),
            )
        {
            out.push(((hi as u8) << 4) | (lo as u8));
            idx += 3;
            continue;
        }
        out.push(bytes[idx]);
        idx += 1;
    }
    out
}

fn decode_base64_bytes(input: &[u8]) -> Option<Vec<u8>> {
    let mut clean: Vec<u8> = input
        .iter()
        .copied()
        .filter(|b| !matches!(b, b'\t' | b'\n' | b'\x0c' | b'\r' | b' '))
        .collect();
    if clean.len().is_multiple_of(4) {
        if clean.ends_with(b"==") {
            clean.truncate(clean.len() - 2);
        } else if clean.last() == Some(&b'=') {
            clean.pop();
        }
    }
    if clean.is_empty() {
        return Some(Vec::new());
    }
    match clean.len() % 4 {
        1 => return None,
        2 => clean.extend_from_slice(b"=="),
        3 => clean.push(b'='),
        _ => {}
    }
    let mut out = Vec::with_capacity(clean.len() / 4 * 3);
    for chunk in clean.as_chunks::<4>().0 {
        let a = base64_val(chunk[0])?;
        let b = base64_val(chunk[1])?;
        out.push((a << 2) | (b >> 4));
        if chunk[2] != b'=' {
            let c = base64_val(chunk[2])?;
            out.push((b << 4) | (c >> 2));
            if chunk[3] != b'=' {
                let d = base64_val(chunk[3])?;
                out.push((c << 6) | d);
            }
        } else if chunk[3] != b'=' {
            return None;
        }
    }
    Some(out)
}

fn base64_val(b: u8) -> Option<u8> {
    match b {
        b'A'..=b'Z' => Some(b - b'A'),
        b'a'..=b'z' => Some(b - b'a' + 26),
        b'0'..=b'9' => Some(b - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::decode_data_url_script;

    #[test]
    fn decode_data_url_script_handles_all_acid3_forms_and_missing_padding() {
        let cases = [
            ("data:text/javascript,d1%20%3D%20'one'%3B", "d1 = 'one';"),
            (
                "data:text/javascript;base64,ZDIgPSAndHdvJzs%3D",
                "d2 = 'two';",
            ),
            (
                "data:text/javascript;base64,%5a%44%4d%67%50%53%41%6e%64%47%68%79%5a%57%55%6e%4f%77%3D%3D",
                "d3 = 'three';",
            ),
            (
                "data:text/javascript;base64,%20ZD%20Qg%0D%0APS%20An%20Zm91cic%0D%0A%207%20",
                "d4 = 'four';",
            ),
            (
                "data:text/javascript,d5%20%3D%20'five%5Cu0027s'%3B",
                "d5 = 'five\\u0027s';",
            ),
            ("DATA:text/javascript;BASE64,ZDIgPSAndHdvJzs", "d2 = 'two';"),
        ];
        for (url, expected) in cases {
            assert_eq!(
                decode_data_url_script(url).as_deref(),
                Some(expected),
                "unexpected decode for {url}"
            );
        }
        assert!(decode_data_url_script("https://example.com/a.js").is_none());
        assert!(decode_data_url_script("data:text/javascript").is_none());
    }
}
