//! RFC 7578 `multipart/form-data` encoder with collision-safe boundaries.

/// Single form field or uploaded file part inside a `multipart/form-data` body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MultipartPart {
    /// UTF-8 text field.
    Text {
        /// Form control name.
        name: String,
        /// Field value.
        value: String,
    },
    /// Binary file upload part.
    File {
        /// Form control name.
        name: String,
        /// Original filename sent in `Content-Disposition`.
        filename: String,
        /// MIME content type for the file part.
        content_type: String,
        /// Raw binary file bytes.
        data: Vec<u8>,
    },
}

/// Encoded `multipart/form-data` payload ready for an HTTP request body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MultipartPayload {
    /// Complete `Content-Type` header value including the boundary parameter.
    pub content_type: String,
    /// Boundary token without leading `--`.
    pub boundary: String,
    /// Raw CRLF-framed request body bytes.
    pub body: Vec<u8>,
}

/// Escape `name` and `filename` parameter values per RFC 7578 / WHATWG FormData rules.
pub fn escape_header_param(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '"' => out.push_str("%22"),
            '\r' => out.push_str("%0D"),
            '\n' => out.push_str("%0A"),
            other => out.push(other),
        }
    }
    out
}

/// Generate a deterministic, collision-safe boundary that does not appear in `parts`.
pub fn generate_boundary(parts: &[MultipartPart]) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for part in parts {
        match part {
            MultipartPart::Text { name, value } => {
                hash = fnv1a_update(hash, name.as_bytes());
                hash = fnv1a_update(hash, &[0]);
                hash = fnv1a_update(hash, value.as_bytes());
            }
            MultipartPart::File {
                name,
                filename,
                content_type,
                data,
            } => {
                hash = fnv1a_update(hash, name.as_bytes());
                hash = fnv1a_update(hash, filename.as_bytes());
                hash = fnv1a_update(hash, content_type.as_bytes());
                hash = fnv1a_update(hash, data);
            }
        }
    }
    let mut attempt: u32 = 0;
    loop {
        let candidate = if attempt == 0 {
            format!("----axp-boundary-{hash:016x}")
        } else {
            format!("----axp-boundary-{hash:016x}-{attempt}")
        };
        if !boundary_collides(&candidate, parts) {
            return candidate;
        }
        attempt = attempt.saturating_add(1);
    }
}

/// Encode `parts` as an RFC 7578 `multipart/form-data` body using CRLF framing.
///
/// When `boundary` is `None` or empty, [`generate_boundary`] selects a deterministic,
/// collision-safe boundary.
pub fn encode_multipart(parts: &[MultipartPart], boundary: Option<&str>) -> MultipartPayload {
    let boundary = match boundary {
        Some(b) if !b.is_empty() => b.to_owned(),
        _ => generate_boundary(parts),
    };
    let mut body = Vec::new();
    for part in parts {
        body.extend_from_slice(b"--");
        body.extend_from_slice(boundary.as_bytes());
        body.extend_from_slice(b"\r\n");
        match part {
            MultipartPart::Text { name, value } => {
                let escaped_name = escape_header_param(name);
                body.extend_from_slice(b"Content-Disposition: form-data; name=\"");
                body.extend_from_slice(escaped_name.as_bytes());
                body.extend_from_slice(b"\"\r\n\r\n");
                body.extend_from_slice(value.as_bytes());
                body.extend_from_slice(b"\r\n");
            }
            MultipartPart::File {
                name,
                filename,
                content_type,
                data,
            } => {
                let escaped_name = escape_header_param(name);
                let escaped_filename = escape_header_param(filename);
                let ct = sanitize_content_type(content_type);
                body.extend_from_slice(b"Content-Disposition: form-data; name=\"");
                body.extend_from_slice(escaped_name.as_bytes());
                body.extend_from_slice(b"\"; filename=\"");
                body.extend_from_slice(escaped_filename.as_bytes());
                body.extend_from_slice(b"\"\r\nContent-Type: ");
                body.extend_from_slice(ct.as_bytes());
                body.extend_from_slice(b"\r\n\r\n");
                body.extend_from_slice(data);
                body.extend_from_slice(b"\r\n");
            }
        }
    }
    body.extend_from_slice(b"--");
    body.extend_from_slice(boundary.as_bytes());
    body.extend_from_slice(b"--\r\n");
    MultipartPayload {
        content_type: format!("multipart/form-data; boundary={boundary}"),
        boundary,
        body,
    }
}

fn fnv1a_update(mut hash: u64, bytes: &[u8]) -> u64 {
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

fn boundary_collides(boundary: &str, parts: &[MultipartPart]) -> bool {
    let needle = boundary.as_bytes();
    parts.iter().any(|part| match part {
        MultipartPart::Text { name, value } => {
            contains_bytes(name.as_bytes(), needle) || contains_bytes(value.as_bytes(), needle)
        }
        MultipartPart::File {
            name,
            filename,
            content_type,
            data,
        } => {
            contains_bytes(name.as_bytes(), needle)
                || contains_bytes(filename.as_bytes(), needle)
                || contains_bytes(content_type.as_bytes(), needle)
                || contains_bytes(data, needle)
        }
    })
}

fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() {
        return true;
    }
    haystack.windows(needle.len()).any(|w| w == needle)
}

fn sanitize_content_type(raw: &str) -> String {
    let cleaned: String = raw.chars().filter(|&c| c != '\r' && c != '\n').collect();
    if cleaned.trim().is_empty() {
        "application/octet-stream".to_owned()
    } else {
        cleaned
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn split_multipart(body: &[u8], boundary: &str) -> Vec<Vec<u8>> {
        let marker = format!("--{boundary}");
        let marker_bytes = marker.as_bytes();
        let mut positions = Vec::new();
        let mut i = 0;
        while i + marker_bytes.len() <= body.len() {
            if &body[i..i + marker_bytes.len()] == marker_bytes {
                positions.push(i);
                i += marker_bytes.len();
            } else {
                i += 1;
            }
        }
        let mut parts = Vec::new();
        for pair in positions.windows(2) {
            let start = pair[0] + marker_bytes.len() + 2; // skip \r\n
            let end = pair[1] - 2; // trim trailing \r\n before next boundary
            parts.push(body[start..end].to_vec());
        }
        parts
    }

    #[test]
    fn encodes_text_and_binary_file_round_trip() {
        let binary = vec![0x00, 0xFF, 0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A];
        let parts = vec![
            MultipartPart::Text {
                name: "title".to_owned(),
                value: "hello world".to_owned(),
            },
            MultipartPart::File {
                name: "upload".to_owned(),
                filename: "logo.png".to_owned(),
                content_type: "image/png".to_owned(),
                data: binary.clone(),
            },
        ];
        let payload = encode_multipart(&parts, Some("fixed-boundary"));
        assert_eq!(
            payload.content_type,
            "multipart/form-data; boundary=fixed-boundary"
        );
        let parsed = split_multipart(&payload.body, "fixed-boundary");
        assert_eq!(parsed.len(), 2);
        assert_eq!(
            std::str::from_utf8(&parsed[0]).unwrap(),
            "Content-Disposition: form-data; name=\"title\"\r\n\r\nhello world"
        );
        let sep = parsed[1].windows(4).position(|w| w == b"\r\n\r\n").unwrap();
        assert_eq!(
            std::str::from_utf8(&parsed[1][..sep]).unwrap(),
            "Content-Disposition: form-data; name=\"upload\"; filename=\"logo.png\"\r\nContent-Type: image/png"
        );
        assert_eq!(&parsed[1][sep + 4..], binary.as_slice());
    }

    #[test]
    fn escapes_quotes_and_newlines_in_disposition() {
        let parts = vec![MultipartPart::File {
            name: "a\"b\r\nc".to_owned(),
            filename: "evil\"\r\n.txt".to_owned(),
            content_type: "text/plain\r\nX-Injected: 1".to_owned(),
            data: b"ok".to_vec(),
        }];
        let payload = encode_multipart(&parts, None);
        let text = String::from_utf8(payload.body).unwrap();
        assert!(text.contains("name=\"a%22b%0D%0Ac\"; filename=\"evil%22%0D%0A.txt\""));
        assert!(text.contains("Content-Type: text/plainX-Injected: 1\r\n\r\n"));
    }

    #[test]
    fn generates_collision_safe_deterministic_boundary() {
        let base_parts = vec![MultipartPart::Text {
            name: "k".to_owned(),
            value: "v".to_owned(),
        }];
        let b1 = generate_boundary(&base_parts);
        let b2 = generate_boundary(&base_parts);
        assert_eq!(b1, b2);
        let colliding = vec![MultipartPart::Text {
            name: "k".to_owned(),
            value: b1.clone(),
        }];
        let b3 = generate_boundary(&colliding);
        assert_ne!(b1, b3);
        assert!(!b1.contains(&b3));
        assert!(!boundary_collides(&b3, &colliding));
    }
}
