//! WebDAV storage backend for encrypted sync delta segments.

use std::collections::{BTreeMap, HashSet};

use crate::backend::SyncBackend;
use crate::crypto::{EncryptedSegment, validate_device_id, validate_profile_id};
use crate::error::SyncError;
use crate::http_client::{HttpSyncClient, HttpSyncConfig};

/// Sync backend backed by a WebDAV collection hierarchy (`<base>/<profile_id>/*.seg`).
pub struct WebDavBackend {
    client: HttpSyncClient,
}

impl WebDavBackend {
    /// Creates a new WebDAV backend using `config`.
    ///
    /// Rejects plaintext `http://` URLs unless `config.allow_loopback_http` is `true`
    /// and the target host is loopback.
    pub fn new(config: HttpSyncConfig) -> Result<Self, SyncError> {
        let client = HttpSyncClient::new(config)?;
        Ok(Self { client })
    }
}

impl SyncBackend for WebDavBackend {
    fn push_segment(&self, segment: &EncryptedSegment) -> Result<(), SyncError> {
        validate_profile_id(&segment.profile_id)?;
        validate_device_id(&segment.device_id)?;

        let collection_path = format!("/{}/", segment.profile_id);
        let mkcol = self.client.request("MKCOL", &collection_path, &[], None)?;
        if !matches!(mkcol.status, 200 | 201 | 204 | 405) {
            return Err(SyncError::Backend {
                message: format!(
                    "WebDAV MKCOL {collection_path} failed with status {}",
                    mkcol.status
                ),
            });
        }

        let segment_path = format!(
            "/{}/{}-{:020}.seg",
            segment.profile_id, segment.device_id, segment.segment_seq
        );
        let payload = serde_json::to_vec(segment)?;
        let put = self.client.request(
            "PUT",
            &segment_path,
            &[("Content-Type", "application/json")],
            Some(&payload),
        )?;
        if !matches!(put.status, 200 | 201 | 204) {
            return Err(SyncError::Backend {
                message: format!(
                    "WebDAV PUT {segment_path} failed with status {}",
                    put.status
                ),
            });
        }
        Ok(())
    }

    fn pull_segments_since(
        &self,
        profile_id: &str,
        cursors: &BTreeMap<String, u64>,
    ) -> Result<Vec<EncryptedSegment>, SyncError> {
        validate_profile_id(profile_id)?;

        let collection_path = format!("/{profile_id}/");
        let propfind =
            self.client
                .request("PROPFIND", &collection_path, &[("Depth", "1")], None)?;
        if propfind.status == 404 {
            return Ok(Vec::new());
        }
        if !matches!(propfind.status, 200 | 207) {
            return Err(SyncError::Backend {
                message: format!(
                    "WebDAV PROPFIND {collection_path} failed with status {}",
                    propfind.status
                ),
            });
        }

        let xml = std::str::from_utf8(&propfind.body).map_err(|_| SyncError::Backend {
            message: "WebDAV PROPFIND response was not valid UTF-8".to_owned(),
        })?;
        let mut segments = Vec::new();
        for filename in extract_seg_filenames(xml) {
            if let Some((dev, seq)) = parse_segment_filename(&filename) {
                let after_seq = cursors.get(dev).copied().unwrap_or(0);
                if seq <= after_seq {
                    continue;
                }
            }
            let get_path = format!("/{profile_id}/{filename}");
            let response = self.client.request("GET", &get_path, &[], None)?;
            if response.status != 200 {
                return Err(SyncError::Backend {
                    message: format!(
                        "WebDAV GET {get_path} failed with status {}",
                        response.status
                    ),
                });
            }
            let segment: EncryptedSegment = serde_json::from_slice(&response.body)?;
            if segment.profile_id != profile_id {
                return Err(SyncError::CorruptSegment {
                    reason: format!("segment profile mismatch in WebDAV object {filename}"),
                });
            }
            validate_device_id(&segment.device_id)?;
            let after_seq = cursors.get(&segment.device_id).copied().unwrap_or(0);
            if segment.segment_seq > after_seq {
                segments.push(segment);
            }
        }

        segments.sort_by(|a, b| {
            a.segment_seq
                .cmp(&b.segment_seq)
                .then_with(|| a.device_id.cmp(&b.device_id))
        });
        Ok(segments)
    }
}

fn extract_seg_filenames(xml: &str) -> Vec<String> {
    let mut names = Vec::new();
    let mut seen = HashSet::new();
    let lower = xml.to_ascii_lowercase();
    let mut cursor = 0usize;
    while let Some(open_rel) = lower[cursor..].find('<') {
        let open_pos = cursor + open_rel;
        let Some(tag_end_rel) = lower[open_pos..].find('>') else {
            break;
        };
        let tag_end = open_pos + tag_end_rel;
        let tag_content = lower[open_pos + 1..tag_end].trim();
        let is_href_open = !tag_content.starts_with('/')
            && !tag_content.ends_with('/')
            && is_href_tag_name(tag_content);
        if is_href_open {
            let content_start = tag_end + 1;
            if let Some(close_rel) = lower[content_start..].find("</") {
                let raw_href = xml[content_start..content_start + close_rel].trim();
                if let Some(name) = sanitize_seg_href(raw_href)
                    && seen.insert(name.clone())
                {
                    names.push(name);
                }
                cursor = content_start + close_rel + 2;
                continue;
            }
            break;
        }
        cursor = tag_end + 1;
    }
    names
}

fn is_href_tag_name(tag_content: &str) -> bool {
    let name = tag_content.split_whitespace().next().unwrap_or("");
    let local = name.rsplit(':').next().unwrap_or(name);
    local == "href"
}

fn sanitize_seg_href(raw_href: &str) -> Option<String> {
    let without_query = raw_href.split(['?', '#']).next().unwrap_or(raw_href);
    let trimmed = without_query.trim_end_matches('/');
    let last_segment = trimmed.rsplit('/').next().unwrap_or(trimmed);
    let decoded = percent_decode(last_segment)?;
    if !decoded.ends_with(".seg") {
        return None;
    }
    if decoded.contains('/') || decoded.contains('\\') || decoded.contains("..") {
        return None;
    }
    if decoded
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-' || b == b'.')
    {
        Some(decoded)
    } else {
        None
    }
}

fn percent_decode(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut idx = 0usize;
    while idx < bytes.len() {
        if bytes[idx] == b'%' {
            if idx + 2 >= bytes.len() {
                return None;
            }
            let hi = hex_digit(bytes[idx + 1])?;
            let lo = hex_digit(bytes[idx + 2])?;
            out.push((hi << 4) | lo);
            idx += 3;
        } else {
            out.push(bytes[idx]);
            idx += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn hex_digit(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn parse_segment_filename(filename: &str) -> Option<(&str, u64)> {
    let stem = filename.strip_suffix(".seg")?;
    let (device_id, seq_str) = stem.rsplit_once('-')?;
    let seq = seq_str.parse::<u64>().ok()?;
    Some((device_id, seq))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_seg_filenames_deduplicates_preserving_order() {
        let xml = r#"
            <d:multistatus>
              <d:response><d:href>/p/dev1-00000000000000000001.seg</d:href></d:response>
              <d:response><d:href>/p/dev1-00000000000000000001.seg</d:href></d:response>
              <d:response><d:href>/p/dev2-00000000000000000002.seg</d:href></d:response>
            </d:multistatus>
        "#;
        assert_eq!(
            extract_seg_filenames(xml),
            vec![
                "dev1-00000000000000000001.seg".to_owned(),
                "dev2-00000000000000000002.seg".to_owned(),
            ]
        );
    }
}
