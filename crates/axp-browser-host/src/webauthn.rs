//! Host-side WebAuthn / passkey ceremony validation broker.

use std::net::IpAddr;
use std::time::Instant;

use axp_browser_proto::{PermissionDecision, PermissionKind};
use serde_json::json;
use url::Url;

use crate::activation::UserActivationState;
use crate::error::HostError;
use crate::permissions::SitePermissionBroker;
use crate::process_pool::ProcessSlotId;
use crate::security_policy::ChildProcessSecurityPolicy;

/// Untrusted renderer-submitted WebAuthn ceremony request awaiting host validation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WebAuthnRequest {
    /// Renderer process slot identifier issuing the request.
    pub slot_id: u64,
    /// Frame identifier claiming to initiate the ceremony.
    pub frame_id: u64,
    /// Relying Party identifier requested by the page.
    pub rp_id: String,
    /// Base64url-encoded ceremony challenge.
    pub challenge_b64url: String,
    /// `true` for `navigator.credentials.create`, `false` for `get`.
    pub is_create: bool,
}

/// Host-validated WebAuthn ceremony envelope ready for authenticator dispatch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ValidatedWebAuthnRequest {
    /// Authoritative HTTPS origin derived from `SiteInstanceKey`.
    pub origin: String,
    /// Validated Relying Party identifier.
    pub rp_id: String,
    /// Host-constructed `clientDataJSON` payload.
    pub client_data_json: String,
    /// `true` for credential creation, `false` for assertion.
    pub is_create: bool,
}

/// Authoritative host broker validating WebAuthn requests against site isolation,
/// `rpId` domain boundaries, human site permissions, and transient human activation.
#[derive(Clone, Debug, Default)]
pub struct WebAuthnBroker;

impl WebAuthnBroker {
    /// Create a new WebAuthn validation broker.
    #[must_use]
    pub fn new() -> Self {
        Self
    }

    /// Validate `req` against authoritative host security, permission, and activation state.
    ///
    /// Callers own user-verification / prompt confirmation and transient activation
    /// consumption upon authenticator dispatch.
    pub fn validate_request(
        &self,
        req: &WebAuthnRequest,
        security_policy: &ChildProcessSecurityPolicy,
        activation: &UserActivationState,
        site_permissions: Option<&SitePermissionBroker>,
        top_site: &str,
        now: Instant,
    ) -> Result<ValidatedWebAuthnRequest, HostError> {
        let slot = ProcessSlotId(req.slot_id);
        security_policy.check_frame_access(slot, req.frame_id)?;

        let site_instance = security_policy.site_instance(slot).ok_or_else(|| {
            HostError::SiteIsolationViolation(format!(
                "unbound renderer process {slot} denied WebAuthn request"
            ))
        })?;
        let (origin_url, canonical_origin) = parse_https_origin(&site_instance.site_origin)?;
        let origin_host = origin_url
            .host_str()
            .ok_or_else(|| {
                HostError::SiteIsolationViolation(format!(
                    "WebAuthn origin `{}` has no valid host",
                    site_instance.site_origin
                ))
            })?
            .to_ascii_lowercase();

        validate_rp_id(&req.rp_id, &origin_host)?;
        validate_challenge(&req.challenge_b64url)?;

        if let Some(broker) = site_permissions
            && broker.get(
                &site_instance.profile_id,
                top_site,
                &canonical_origin,
                PermissionKind::WebAuthn,
            )? == PermissionDecision::Deny
        {
            return Err(HostError::SiteIsolationViolation(format!(
                "WebAuthn denied by site permission for `{canonical_origin}`"
            )));
        }

        if !activation.has_transient_activation(req.frame_id, now) {
            return Err(HostError::SiteIsolationViolation(format!(
                "WebAuthn frame {} lacks transient human activation",
                req.frame_id
            )));
        }

        let ceremony_type = if req.is_create {
            "webauthn.create"
        } else {
            "webauthn.get"
        };
        let client_data_json = json!({
            "type": ceremony_type,
            "challenge": req.challenge_b64url,
            "origin": canonical_origin,
            "crossOrigin": false,
        })
        .to_string();

        Ok(ValidatedWebAuthnRequest {
            origin: canonical_origin,
            rp_id: req.rp_id.clone(),
            client_data_json,
            is_create: req.is_create,
        })
    }
}

fn parse_https_origin(raw_origin: &str) -> Result<(Url, String), HostError> {
    let parsed = Url::parse(raw_origin).map_err(|_| {
        HostError::SiteIsolationViolation(format!("invalid WebAuthn origin `{raw_origin}`"))
    })?;
    if parsed.scheme() != "https" || parsed.host_str().is_none() {
        return Err(HostError::SiteIsolationViolation(format!(
            "WebAuthn requires an https:// origin with a valid host, got `{raw_origin}`"
        )));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(HostError::SiteIsolationViolation(format!(
            "WebAuthn origin must not contain credentials: `{raw_origin}`"
        )));
    }
    let canonical = parsed.origin().ascii_serialization();
    Ok((parsed, canonical))
}

fn validate_challenge(challenge: &str) -> Result<(), HostError> {
    if challenge.is_empty()
        || !challenge
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return Err(HostError::SiteIsolationViolation(
            "WebAuthn challenge must be non-empty ASCII base64url".to_owned(),
        ));
    }
    Ok(())
}

fn validate_rp_id(rp_id: &str, origin_host: &str) -> Result<(), HostError> {
    if rp_id.is_empty()
        || rp_id.len() > 253
        || rp_id.starts_with('.')
        || rp_id.ends_with('.')
        || rp_id.bytes().any(|b| b.is_ascii_whitespace())
    {
        return Err(HostError::SiteIsolationViolation(format!(
            "invalid WebAuthn rp_id `{rp_id}`"
        )));
    }
    if rp_id.parse::<IpAddr>().is_ok() {
        return Err(HostError::SiteIsolationViolation(format!(
            "WebAuthn rp_id `{rp_id}` must not be an IP literal"
        )));
    }
    for label in rp_id.split('.') {
        if label.is_empty()
            || label.len() > 63
            || label.starts_with('-')
            || label.ends_with('-')
            || !label
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        {
            return Err(HostError::SiteIsolationViolation(format!(
                "invalid WebAuthn rp_id DNS label in `{rp_id}`"
            )));
        }
    }
    if !rp_id.contains('.') && rp_id != "localhost" {
        return Err(HostError::SiteIsolationViolation(format!(
            "single-label public suffix rp_id `{rp_id}` rejected"
        )));
    }
    let exact_match = origin_host == rp_id;
    let suffix_match = origin_host
        .strip_suffix(rp_id)
        .is_some_and(|prefix| prefix.ends_with('.'));
    if !exact_match && !suffix_match {
        return Err(HostError::SiteIsolationViolation(format!(
            "WebAuthn rp_id `{rp_id}` does not match origin host `{origin_host}`"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::process_pool::{CoopCoepGroup, SiteInstanceKey};

    fn setup_policy(origin: &str) -> (ChildProcessSecurityPolicy, UserActivationState, Instant) {
        let mut policy = ChildProcessSecurityPolicy::new();
        let slot = ProcessSlotId(1);
        policy.bind_process(
            slot,
            SiteInstanceKey {
                profile_id: "default".to_owned(),
                site_origin: origin.to_owned(),
                coop_coep: CoopCoepGroup::Default,
                backend: axp_browser_proto::EngineBackendKind::Core,
            },
        );
        policy.bind_frame(slot, 10).expect("bind frame");
        let mut activation = UserActivationState::new();
        let now = Instant::now();
        activation.notify_human_input(10, now);
        (policy, activation, now)
    }

    #[test]
    fn validates_create_and_get_and_builds_client_data_json() -> Result<(), HostError> {
        let (policy, activation, now) = setup_policy("https://auth.example.com");
        let broker = WebAuthnBroker::new();
        let req = WebAuthnRequest {
            slot_id: 1,
            frame_id: 10,
            rp_id: "example.com".to_owned(),
            challenge_b64url: "abc123".to_owned(),
            is_create: true,
        };
        let validated = broker.validate_request(
            &req,
            &policy,
            &activation,
            None,
            "https://example.com",
            now,
        )?;
        assert_eq!(validated.origin, "https://auth.example.com");
        assert!(
            validated
                .client_data_json
                .contains("\"type\":\"webauthn.create\"")
        );
        assert!(validated.client_data_json.contains("\"crossOrigin\":false"));
        Ok(())
    }

    #[test]
    fn rejects_http_origin_bad_rp_id_missing_activation_and_deny() -> Result<(), HostError> {
        let broker = WebAuthnBroker::new();

        let (http_policy, activation, now) = setup_policy("http://example.com");
        let req = WebAuthnRequest {
            slot_id: 1,
            frame_id: 10,
            rp_id: "example.com".to_owned(),
            challenge_b64url: "c".to_owned(),
            is_create: false,
        };
        assert!(
            broker
                .validate_request(
                    &req,
                    &http_policy,
                    &activation,
                    None,
                    "http://example.com",
                    now
                )
                .is_err()
        );

        let (policy, activation, now) = setup_policy("https://app.example.com");
        for bad_rp in [
            "com",
            "notexample.com",
            "Example.com",
            "127.0.0.1",
            ".example.com",
            "example.com.",
        ] {
            let bad = WebAuthnRequest {
                rp_id: bad_rp.to_owned(),
                ..req.clone()
            };
            assert!(
                broker
                    .validate_request(
                        &bad,
                        &policy,
                        &activation,
                        None,
                        "https://app.example.com",
                        now
                    )
                    .is_err(),
                "expected rejection for rp_id {bad_rp}"
            );
        }

        let no_activation = UserActivationState::new();
        assert!(
            broker
                .validate_request(
                    &req,
                    &policy,
                    &no_activation,
                    None,
                    "https://app.example.com",
                    now
                )
                .is_err()
        );

        let perms = SitePermissionBroker::in_memory()?;
        perms.set(
            "default",
            "https://app.example.com",
            "https://app.example.com",
            PermissionKind::WebAuthn,
            PermissionDecision::Deny,
        )?;
        assert!(
            broker
                .validate_request(
                    &req,
                    &policy,
                    &activation,
                    Some(&perms),
                    "https://app.example.com",
                    now
                )
                .is_err()
        );
        Ok(())
    }
}
