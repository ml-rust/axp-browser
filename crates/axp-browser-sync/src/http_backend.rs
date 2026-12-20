//! Self-hosted HTTP(S) REST sync backend for encrypted delta segments.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::backend::SyncBackend;
use crate::crypto::{EncryptedSegment, validate_device_id, validate_profile_id};
use crate::error::SyncError;
use crate::http_client::{HttpSyncClient, HttpSyncConfig};

#[derive(Serialize)]
struct PullRequest<'a> {
    cursors: &'a BTreeMap<String, u64>,
}

#[derive(Deserialize)]
struct PullResponse {
    segments: Vec<EncryptedSegment>,
}

/// Sync backend targeting a self-hosted HTTP(S) delta log API.
///
/// Endpoints:
/// - `PUT /v1/profiles/<profile_id>/segments/<device_id>/<seq>`
/// - `POST /v1/profiles/<profile_id>/segments/pull`
pub struct SelfHostedHttpBackend {
    client: HttpSyncClient,
}

impl SelfHostedHttpBackend {
    /// Creates a new self-hosted HTTP(S) backend using `config`.
    ///
    /// Rejects plaintext `http://` URLs unless `config.allow_loopback_http` is `true`
    /// and the target host is loopback.
    pub fn new(config: HttpSyncConfig) -> Result<Self, SyncError> {
        let client = HttpSyncClient::new(config)?;
        Ok(Self { client })
    }
}

impl SyncBackend for SelfHostedHttpBackend {
    fn push_segment(&self, segment: &EncryptedSegment) -> Result<(), SyncError> {
        validate_profile_id(&segment.profile_id)?;
        validate_device_id(&segment.device_id)?;

        let path = format!(
            "/v1/profiles/{}/segments/{}/{}",
            segment.profile_id, segment.device_id, segment.segment_seq
        );
        let payload = serde_json::to_vec(segment)?;
        let response = self.client.request(
            "PUT",
            &path,
            &[("Content-Type", "application/json")],
            Some(&payload),
        )?;
        if !matches!(response.status, 200 | 201 | 204) {
            return Err(SyncError::Backend {
                message: format!(
                    "HTTP sync PUT {path} failed with status {}",
                    response.status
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

        let path = format!("/v1/profiles/{profile_id}/segments/pull");
        let req_body = serde_json::to_vec(&PullRequest { cursors })?;
        let response = self.client.request(
            "POST",
            &path,
            &[("Content-Type", "application/json")],
            Some(&req_body),
        )?;
        if response.status != 200 {
            return Err(SyncError::Backend {
                message: format!(
                    "HTTP sync POST {path} failed with status {}",
                    response.status
                ),
            });
        }

        let parsed: PullResponse = serde_json::from_slice(&response.body)?;
        let mut out = Vec::with_capacity(parsed.segments.len());
        for segment in parsed.segments {
            if segment.profile_id != profile_id {
                return Err(SyncError::CorruptSegment {
                    reason: format!(
                        "HTTP sync segment profile mismatch: expected `{profile_id}`, got `{}`",
                        segment.profile_id
                    ),
                });
            }
            validate_device_id(&segment.device_id)?;
            let after_seq = cursors.get(&segment.device_id).copied().unwrap_or(0);
            if segment.segment_seq > after_seq {
                out.push(segment);
            }
        }
        out.sort_by(|a, b| {
            a.segment_seq
                .cmp(&b.segment_seq)
                .then_with(|| a.device_id.cmp(&b.device_id))
        });
        Ok(out)
    }
}
