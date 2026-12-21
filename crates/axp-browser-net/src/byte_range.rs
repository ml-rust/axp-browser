//! HTTP `Range`, `If-Range`, and `206 Partial Content` `Content-Range` helpers.

use crate::error::NetError;

/// Outbound HTTP byte-range specification (`bytes=...`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ByteRangeSpec {
    /// Explicit start offset with an optional inclusive end offset (`bytes=<start>-<end?>`).
    Explicit {
        /// Zero-based inclusive starting byte offset.
        start: u64,
        /// Optional zero-based inclusive ending byte offset.
        end: Option<u64>,
    },
    /// Trailing suffix length from the end of the representation (`bytes=-<length>`).
    Suffix {
        /// Number of trailing bytes requested (must be `>= 1`).
        length: u64,
    },
}

impl ByteRangeSpec {
    /// Format as an HTTP `Range` header field value (`bytes=...`).
    #[must_use]
    pub fn to_header_value(self) -> String {
        match self {
            Self::Explicit {
                start,
                end: Some(end),
            } => format!("bytes={start}-{end}"),
            Self::Explicit { start, end: None } => format!("bytes={start}-"),
            Self::Suffix { length } => format!("bytes=-{length}"),
        }
    }

    /// Build a `(name, value)` header tuple for outbound requests.
    #[must_use]
    pub fn to_header(self) -> (String, String) {
        ("range".to_owned(), self.to_header_value())
    }

    /// Parse a single HTTP byte-range specification (`bytes=<start>-<end?>` or `bytes=-<suffix>`).
    pub fn parse(header_value: &str) -> Result<Self, NetError> {
        let trimmed = header_value.trim();
        let Some(rest) = trimmed
            .strip_prefix("bytes=")
            .or_else(|| trimmed.strip_prefix("BYTES="))
            .or_else(|| {
                trimmed
                    .len()
                    .checked_sub(6)
                    .filter(|_| {
                        trimmed
                            .as_bytes()
                            .get(..6)
                            .is_some_and(|p| p.eq_ignore_ascii_case(b"bytes="))
                    })
                    .and_then(|_| trimmed.get(6..))
            })
        else {
            return Err(NetError::InvalidRange {
                header: header_value.to_owned(),
                reason: "missing `bytes=` unit prefix".to_owned(),
            });
        };

        let spec = rest.trim();
        let Some((start_s, end_s)) = spec.split_once('-') else {
            return Err(NetError::InvalidRange {
                header: header_value.to_owned(),
                reason: "missing `-` range separator".to_owned(),
            });
        };
        if end_s.contains('-') || spec.contains(',') {
            return Err(NetError::InvalidRange {
                header: header_value.to_owned(),
                reason: "only a single byte-range spec is supported".to_owned(),
            });
        }

        if start_s.is_empty() {
            let length = parse_u64_strict(end_s, header_value, "invalid suffix length")?;
            if length == 0 {
                return Err(NetError::InvalidRange {
                    header: header_value.to_owned(),
                    reason: "suffix length must be >= 1".to_owned(),
                });
            }
            return Ok(Self::Suffix { length });
        }

        let start = parse_u64_strict(start_s, header_value, "invalid range start")?;
        if end_s.is_empty() {
            return Ok(Self::Explicit { start, end: None });
        }
        let end = parse_u64_strict(end_s, header_value, "invalid range end")?;
        if end < start {
            return Err(NetError::InvalidRange {
                header: header_value.to_owned(),
                reason: "range end is less than start".to_owned(),
            });
        }
        Ok(Self::Explicit {
            start,
            end: Some(end),
        })
    }
}

/// Parsed inbound `Content-Range: bytes <start>-<end>/<total|*>` header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContentRange {
    /// Zero-based inclusive starting byte offset.
    pub start: u64,
    /// Zero-based inclusive ending byte offset.
    pub end: u64,
    /// Total representation length in bytes, or `None` when the server sent `*`.
    pub total: Option<u64>,
}

impl ContentRange {
    /// Parse an HTTP `Content-Range` header value.
    pub fn parse(header_value: &str) -> Result<Self, NetError> {
        let trimmed = header_value.trim();
        let Some((unit, rest)) = trimmed.split_once(' ') else {
            return Err(NetError::InvalidRange {
                header: header_value.to_owned(),
                reason: "missing unit and range span".to_owned(),
            });
        };
        if !unit.eq_ignore_ascii_case("bytes") {
            return Err(NetError::InvalidRange {
                header: header_value.to_owned(),
                reason: format!("unsupported range unit `{unit}`"),
            });
        }
        let Some((span, total_s)) = rest.split_once('/') else {
            return Err(NetError::InvalidRange {
                header: header_value.to_owned(),
                reason: "missing `/` total separator".to_owned(),
            });
        };
        let total = if total_s == "*" {
            None
        } else {
            Some(parse_u64_strict(
                total_s,
                header_value,
                "invalid total length",
            )?)
        };
        let Some((start_s, end_s)) = span.split_once('-') else {
            return Err(NetError::InvalidRange {
                header: header_value.to_owned(),
                reason: "missing `-` span separator".to_owned(),
            });
        };
        let start = parse_u64_strict(start_s, header_value, "invalid start offset")?;
        let end = parse_u64_strict(end_s, header_value, "invalid end offset")?;
        if end < start {
            return Err(NetError::InvalidRange {
                header: header_value.to_owned(),
                reason: "end offset is less than start offset".to_owned(),
            });
        }
        if let Some(t) = total
            && end >= t
        {
            return Err(NetError::InvalidRange {
                header: header_value.to_owned(),
                reason: "end offset is >= total length".to_owned(),
            });
        }
        Ok(Self { start, end, total })
    }

    /// Number of bytes covered by this inclusive range (`end - start + 1`).
    #[must_use]
    pub const fn length(self) -> u64 {
        self.end.saturating_sub(self.start).saturating_add(1)
    }
}

/// Return `true` when `status` is `206 Partial Content`.
#[must_use]
pub const fn is_partial_content(status: u16) -> bool {
    status == 206
}

/// Return `true` if `headers` contains an HTTP `Range` request header.
#[must_use]
pub fn has_range_header(headers: &[(String, String)]) -> bool {
    headers
        .iter()
        .any(|(name, _)| name.eq_ignore_ascii_case("range"))
}

/// Parse the first `Content-Range` response header, if present.
pub fn parse_response_content_range(
    headers: &[(String, String)],
) -> Result<Option<ContentRange>, NetError> {
    let Some((_, value)) = headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("content-range"))
    else {
        return Ok(None);
    };
    ContentRange::parse(value).map(Some)
}

/// Build an outbound `If-Range` header tuple from an `ETag` or HTTP-date validator.
pub fn format_if_range_header(validator: &str) -> Result<(String, String), NetError> {
    if validator.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return Err(NetError::InvalidRange {
            header: validator.to_owned(),
            reason: "If-Range validator contains control characters".to_owned(),
        });
    }
    let trimmed = validator.trim();
    if trimmed.is_empty() {
        return Err(NetError::InvalidRange {
            header: validator.to_owned(),
            reason: "If-Range validator is empty".to_owned(),
        });
    }
    Ok(("if-range".to_owned(), trimmed.to_owned()))
}

fn parse_u64_strict(raw: &str, header: &str, reason: &str) -> Result<u64, NetError> {
    if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return Err(NetError::InvalidRange {
            header: header.to_owned(),
            reason: reason.to_owned(),
        });
    }
    raw.parse::<u64>().map_err(|_| NetError::InvalidRange {
        header: header.to_owned(),
        reason: reason.to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_and_parses_byte_range_specs() -> Result<(), NetError> {
        let explicit = ByteRangeSpec::Explicit {
            start: 0,
            end: Some(1023),
        };
        assert_eq!(explicit.to_header_value(), "bytes=0-1023");
        assert_eq!(ByteRangeSpec::parse("bytes=0-1023")?, explicit);

        let open = ByteRangeSpec::Explicit {
            start: 500,
            end: None,
        };
        assert_eq!(open.to_header_value(), "bytes=500-");
        assert_eq!(ByteRangeSpec::parse("BYTES=500-")?, open);

        let suffix = ByteRangeSpec::Suffix { length: 256 };
        assert_eq!(suffix.to_header_value(), "bytes=-256");
        assert_eq!(ByteRangeSpec::parse("bytes=-256")?, suffix);

        assert!(ByteRangeSpec::parse("bytes=-0").is_err());
        assert!(ByteRangeSpec::parse("bytes=10-5").is_err());
        assert!(ByteRangeSpec::parse("items=0-5").is_err());
        assert!(ByteRangeSpec::parse("bytes=0-1, 2-3").is_err());
        Ok(())
    }

    #[test]
    fn parses_valid_and_rejects_invalid_content_range() -> Result<(), NetError> {
        let cr = ContentRange::parse("bytes 0-99/1000")?;
        assert_eq!(cr.start, 0);
        assert_eq!(cr.end, 99);
        assert_eq!(cr.total, Some(1000));
        assert_eq!(cr.length(), 100);

        let unknown = ContentRange::parse("bytes 200-299/*")?;
        assert_eq!(unknown.total, None);
        assert_eq!(unknown.length(), 100);

        assert!(ContentRange::parse("bytes 100-50/1000").is_err());
        assert!(ContentRange::parse("bytes 0-1000/1000").is_err());
        assert!(ContentRange::parse("chars 0-5/10").is_err());
        assert!(ContentRange::parse("bytes */1000").is_err());
        assert!(ContentRange::parse("bytes\t0-9/10").is_err());
        assert!(ContentRange::parse("bytes  0-9/10").is_err());
        assert!(ContentRange::parse("bytes 0 - 9/10").is_err());
        assert!(ContentRange::parse("bytes 0-9 / 10").is_err());
        Ok(())
    }

    #[test]
    fn response_helpers_detect_partial_content_and_range_headers() -> Result<(), NetError> {
        assert!(is_partial_content(206));
        assert!(!is_partial_content(200));

        let req_headers = vec![("Range".to_owned(), "bytes=0-9".to_owned())];
        assert!(has_range_header(&req_headers));
        assert!(!has_range_header(&[]));

        let resp_headers = vec![("Content-Range".to_owned(), "bytes 0-9/50".to_owned())];
        assert_eq!(
            parse_response_content_range(&resp_headers)?,
            Some(ContentRange {
                start: 0,
                end: 9,
                total: Some(50),
            })
        );
        assert_eq!(
            format_if_range_header(" \"etag-v1\" ")?,
            ("if-range".to_owned(), "\"etag-v1\"".to_owned())
        );
        assert!(format_if_range_header("").is_err());
        assert!(format_if_range_header("\"v1\"\r\nX-Injected: 1").is_err());
        assert!(format_if_range_header("\"v1\"\n").is_err());
        Ok(())
    }
}
