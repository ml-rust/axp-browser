//! Bounded HTTP `Content-Encoding` decompression (`gzip`, `deflate`, `br`, `zstd`).
//!
//! Decodes stacked encodings in reverse header order and caps every decode pass
//! using `std::io::Read::take(max_body_bytes as u64 + 1)` so decompression bombs
//! fail immediately with [`NetError::ResponseTooLarge`].

use std::io::Read;

use brotli::Decompressor as BrotliDecoder;
use flate2::read::{DeflateDecoder, GzDecoder, ZlibDecoder};
use ruzstd::decoding::StreamingDecoder as ZstdDecoder;

use crate::error::NetError;

/// Default `Accept-Encoding` header value sent on outbound HTTP requests.
pub const DEFAULT_ACCEPT_ENCODING: &str = "gzip, deflate, br, zstd";

/// Maximum number of `Content-Encoding` tokens or non-identity layers allowed.
pub const MAX_CONTENT_ENCODING_LAYERS: usize = 5;

const BROTLI_BUFFER_SIZE: usize = 4096;

/// Supported HTTP `Content-Encoding` algorithms.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContentEncoding {
    /// No transformation applied (`identity`).
    Identity,
    /// RFC 1952 gzip stream (`gzip` / `x-gzip`).
    Gzip,
    /// RFC 1950 zlib stream with RFC 1951 raw deflate fallback (`deflate`).
    Deflate,
    /// RFC 7932 Brotli stream (`br`).
    Br,
    /// RFC 8878 Zstandard stream (`zstd`).
    Zstd,
}

impl ContentEncoding {
    /// Canonical lowercase header token for diagnostics.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Identity => "identity",
            Self::Gzip => "gzip",
            Self::Deflate => "deflate",
            Self::Br => "br",
            Self::Zstd => "zstd",
        }
    }
}

/// Parse a comma-separated `Content-Encoding` header value in applied order.
pub fn parse_content_encoding(header_value: &str) -> Result<Vec<ContentEncoding>, NetError> {
    let mut encodings = Vec::new();
    for raw in header_value.split(',') {
        let token = raw.trim().to_ascii_lowercase();
        if token.is_empty() {
            continue;
        }
        let parsed = match token.as_str() {
            "identity" => ContentEncoding::Identity,
            "gzip" | "x-gzip" => ContentEncoding::Gzip,
            "deflate" => ContentEncoding::Deflate,
            "br" => ContentEncoding::Br,
            "zstd" => ContentEncoding::Zstd,
            other => {
                return Err(NetError::ContentEncodingError {
                    encoding: other.to_owned(),
                    message: "unsupported content encoding".to_owned(),
                });
            }
        };
        encodings.push(parsed);
        if encodings.len() > MAX_CONTENT_ENCODING_LAYERS {
            return Err(NetError::ContentEncodingError {
                encoding: "chain".to_owned(),
                message: format!(
                    "too many content-encoding layers (limit {MAX_CONTENT_ENCODING_LAYERS})"
                ),
            });
        }
    }
    Ok(encodings)
}

/// Decompress `data` across `encodings` in reverse order with a strict output cap.
///
/// Every decoding pass bounds output via `Read::take(max_body_bytes + 1)` and
/// returns [`NetError::ResponseTooLarge`] as soon as output exceeds `max_body_bytes`.
pub fn decompress_body(
    data: &[u8],
    encodings: &[ContentEncoding],
    max_body_bytes: usize,
) -> Result<Vec<u8>, NetError> {
    let non_identity_count = encodings
        .iter()
        .filter(|&&e| e != ContentEncoding::Identity)
        .count();
    if encodings.len() > MAX_CONTENT_ENCODING_LAYERS
        || non_identity_count > MAX_CONTENT_ENCODING_LAYERS
    {
        return Err(NetError::ContentEncodingError {
            encoding: "chain".to_owned(),
            message: format!(
                "too many content-encoding layers (limit {MAX_CONTENT_ENCODING_LAYERS})"
            ),
        });
    }
    if data.is_empty() {
        return Ok(Vec::new());
    }
    let mut current = data.to_vec();
    for &encoding in encodings.iter().rev() {
        if encoding == ContentEncoding::Identity {
            continue;
        }
        current = decode_single(&current, encoding, max_body_bytes)?;
    }
    Ok(current)
}

/// Inspect `Content-Encoding` headers, decode `body` in place, strip
/// `Content-Encoding`, and update `Content-Length` when decoding occurs.
///
/// Returns `Ok(true)` if at least one non-identity encoding was decoded.
pub fn decode_response_headers_and_body(
    headers: &mut Vec<(String, String)>,
    body: &mut Vec<u8>,
    max_body_bytes: usize,
) -> Result<bool, NetError> {
    let mut encodings = Vec::new();
    for (name, value) in headers.iter() {
        if name.eq_ignore_ascii_case("content-encoding") {
            encodings.extend(parse_content_encoding(value)?);
            if encodings.len() > MAX_CONTENT_ENCODING_LAYERS {
                return Err(NetError::ContentEncodingError {
                    encoding: "chain".to_owned(),
                    message: format!(
                        "too many content-encoding layers (limit {MAX_CONTENT_ENCODING_LAYERS})"
                    ),
                });
            }
        }
    }
    let has_transform = encodings.iter().any(|e| *e != ContentEncoding::Identity);
    if !has_transform {
        return Ok(false);
    }
    if body.is_empty() {
        strip_and_update_headers(headers, 0);
        return Ok(true);
    }
    let decoded = decompress_body(body, &encodings, max_body_bytes)?;
    let decoded_len = decoded.len();
    *body = decoded;
    strip_and_update_headers(headers, decoded_len);
    Ok(true)
}

fn strip_and_update_headers(headers: &mut Vec<(String, String)>, decoded_len: usize) {
    headers.retain(|(name, _)| {
        !name.eq_ignore_ascii_case("content-encoding")
            && !name.eq_ignore_ascii_case("content-length")
    });
    headers.push(("content-length".to_owned(), decoded_len.to_string()));
}

fn decode_single(
    input: &[u8],
    encoding: ContentEncoding,
    max_body_bytes: usize,
) -> Result<Vec<u8>, NetError> {
    match encoding {
        ContentEncoding::Identity => Ok(input.to_vec()),
        ContentEncoding::Gzip => read_bounded(GzDecoder::new(input), "gzip", max_body_bytes),
        ContentEncoding::Deflate => decode_deflate(input, max_body_bytes),
        ContentEncoding::Br => read_bounded(
            BrotliDecoder::new(input, BROTLI_BUFFER_SIZE),
            "br",
            max_body_bytes,
        ),
        ContentEncoding::Zstd => {
            let decoder =
                ZstdDecoder::new(input).map_err(|err| NetError::ContentEncodingError {
                    encoding: "zstd".to_owned(),
                    message: err.to_string(),
                })?;
            read_bounded(decoder, "zstd", max_body_bytes)
        }
    }
}

fn decode_deflate(input: &[u8], max_body_bytes: usize) -> Result<Vec<u8>, NetError> {
    match read_bounded(ZlibDecoder::new(input), "deflate", max_body_bytes) {
        Ok(bytes) => Ok(bytes),
        Err(err @ NetError::ResponseTooLarge { .. }) => Err(err),
        Err(_) => read_bounded(DeflateDecoder::new(input), "deflate", max_body_bytes),
    }
}

fn read_bounded<R: Read>(
    reader: R,
    encoding: &str,
    max_body_bytes: usize,
) -> Result<Vec<u8>, NetError> {
    let cap = u64::try_from(max_body_bytes)
        .unwrap_or(u64::MAX)
        .saturating_add(1);
    let mut limited = reader.take(cap);
    let mut out = Vec::new();
    limited
        .read_to_end(&mut out)
        .map_err(|err| NetError::ContentEncodingError {
            encoding: encoding.to_owned(),
            message: err.to_string(),
        })?;
    if out.len() > max_body_bytes {
        return Err(NetError::ResponseTooLarge {
            limit: max_body_bytes,
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn encode_gzip(input: &[u8]) -> Result<Vec<u8>, std::io::Error> {
        let mut enc = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        enc.write_all(input)?;
        enc.finish()
    }

    fn encode_zlib(input: &[u8]) -> Result<Vec<u8>, std::io::Error> {
        let mut enc = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        enc.write_all(input)?;
        enc.finish()
    }

    fn encode_raw_deflate(input: &[u8]) -> Result<Vec<u8>, std::io::Error> {
        let mut enc =
            flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
        enc.write_all(input)?;
        enc.finish()
    }

    fn encode_brotli(input: &[u8]) -> Result<Vec<u8>, std::io::Error> {
        let mut out = Vec::new();
        {
            let mut enc = brotli::CompressorWriter::new(&mut out, 4096, 5, 22);
            enc.write_all(input)?;
        }
        Ok(out)
    }

    fn encode_zstd(input: &[u8]) -> Vec<u8> {
        ruzstd::encoding::compress_to_vec(input, ruzstd::encoding::CompressionLevel::Fastest)
    }

    #[test]
    fn round_trip_all_supported_encodings() -> Result<(), Box<dyn std::error::Error>> {
        let payload = b"axp-browser content encoding round-trip test payload 1234567890!";

        let gz = encode_gzip(payload)?;
        assert_eq!(
            decompress_body(&gz, &[ContentEncoding::Gzip], 4096)?,
            payload
        );

        let zl = encode_zlib(payload)?;
        assert_eq!(
            decompress_body(&zl, &[ContentEncoding::Deflate], 4096)?,
            payload
        );

        let raw = encode_raw_deflate(payload)?;
        assert_eq!(
            decompress_body(&raw, &[ContentEncoding::Deflate], 4096)?,
            payload
        );

        let br = encode_brotli(payload)?;
        assert_eq!(decompress_body(&br, &[ContentEncoding::Br], 4096)?, payload);

        let zs = encode_zstd(payload);
        assert_eq!(
            decompress_body(&zs, &[ContentEncoding::Zstd], 4096)?,
            payload
        );

        assert_eq!(
            decompress_body(payload, &[ContentEncoding::Identity], 4096)?,
            payload
        );
        Ok(())
    }

    #[test]
    fn decodes_chained_encodings_in_reverse_order_and_updates_headers()
    -> Result<(), Box<dyn std::error::Error>> {
        let payload = b"chained gzip then brotli payload";
        let step1 = encode_gzip(payload)?;
        let step2 = encode_brotli(&step1)?;
        let mut body = step2;
        let mut headers = vec![
            ("content-type".to_owned(), "text/plain".to_owned()),
            ("content-encoding".to_owned(), "gzip, br".to_owned()),
            ("content-length".to_owned(), body.len().to_string()),
        ];

        let changed = decode_response_headers_and_body(&mut headers, &mut body, 4096)?;
        assert!(changed);
        assert_eq!(body, payload);
        assert!(
            !headers
                .iter()
                .any(|(k, _)| k.eq_ignore_ascii_case("content-encoding"))
        );
        let len_hdr = headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("content-length"))
            .map(|(_, v)| v.as_str());
        assert_eq!(len_hdr, Some("32"));
        Ok(())
    }

    #[test]
    fn rejects_decompression_bomb_above_cap() -> Result<(), Box<dyn std::error::Error>> {
        let zeros = vec![0u8; 64 * 1024];
        let gz = encode_gzip(&zeros)?;
        assert!(gz.len() < 1024);

        let err = decompress_body(&gz, &[ContentEncoding::Gzip], 1024);
        assert_eq!(err, Err(NetError::ResponseTooLarge { limit: 1024 }));

        let br = encode_brotli(&zeros)?;
        let err_br = decompress_body(&br, &[ContentEncoding::Br], 1024);
        assert_eq!(err_br, Err(NetError::ResponseTooLarge { limit: 1024 }));

        let zs = encode_zstd(&zeros);
        let err_zs = decompress_body(&zs, &[ContentEncoding::Zstd], 1024);
        assert_eq!(err_zs, Err(NetError::ResponseTooLarge { limit: 1024 }));
        Ok(())
    }

    #[test]
    fn rejects_unknown_encoding_and_corrupt_streams() {
        let unknown = parse_content_encoding("gzip, lzma");
        assert!(matches!(
            unknown,
            Err(NetError::ContentEncodingError { .. })
        ));

        let corrupt_gz = decompress_body(b"not-valid-gzip", &[ContentEncoding::Gzip], 1024);
        assert!(matches!(
            corrupt_gz,
            Err(NetError::ContentEncodingError { .. })
        ));

        let corrupt_zs = decompress_body(b"not-valid-zstd", &[ContentEncoding::Zstd], 1024);
        assert!(matches!(
            corrupt_zs,
            Err(NetError::ContentEncodingError { .. })
        ));
    }

    #[test]
    fn rejects_excessive_content_encoding_layers() {
        assert_eq!(
            parse_content_encoding("gzip, br, zstd, deflate, gzip")
                .map(|v| v.len())
                .ok(),
            Some(MAX_CONTENT_ENCODING_LAYERS)
        );
        assert!(matches!(
            parse_content_encoding("gzip, br, zstd, deflate, gzip, br"),
            Err(NetError::ContentEncodingError { .. })
        ));
        assert!(matches!(
            parse_content_encoding("identity, identity, identity, identity, identity, identity"),
            Err(NetError::ContentEncodingError { .. })
        ));

        let too_many = vec![ContentEncoding::Gzip; MAX_CONTENT_ENCODING_LAYERS + 1];
        assert!(matches!(
            decompress_body(b"", &too_many, 1024),
            Err(NetError::ContentEncodingError { .. })
        ));

        let mut headers = vec![
            ("content-encoding".to_owned(), "gzip, br, zstd".to_owned()),
            ("content-encoding".to_owned(), "gzip, br, zstd".to_owned()),
        ];
        let mut body = Vec::new();
        assert!(matches!(
            decode_response_headers_and_body(&mut headers, &mut body, 1024),
            Err(NetError::ContentEncodingError { .. })
        ));
    }
}
