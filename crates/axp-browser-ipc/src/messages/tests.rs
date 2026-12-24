//! Unit tests for IPC wire message encoding and round-trips.

use super::*;
use crate::fnv1a_64_hex;
use crate::messages_permissions::{
    WireCredentialsMode, WireGeolocationResult, WirePermissionDecision, WirePermissionKind,
    WireSubresourceKind,
};

#[test]
fn navigated_with_subresource_hints_round_trips() {
    let response = WireResponse {
        request_id: 42,
        reply: RendererToHost::Navigated {
            tab_id: 1,
            frame_id: 2,
            origin_id: 3,
            document_epoch: 4,
            url: "https://example.test/page".to_string(),
            subresources: vec![
                WireSubresourceHint::get(WireSubresourceKind::Image, "/assets/logo.png"),
                WireSubresourceHint::get(WireSubresourceKind::Stylesheet, "/assets/main.css"),
                WireSubresourceHint::get(
                    WireSubresourceKind::Script,
                    "https://cdn.example.test/app.js",
                ),
            ],
            local_storage_writes: Vec::new(),
            outbound_cross_process_messages: Vec::new(),
        },
    };

    let encoded = response
        .encode_checked()
        .expect("encode navigated with subresources");
    let decoded =
        WireResponse::decode_checked(&encoded).expect("decode navigated with subresources");
    assert_eq!(decoded, response);
}

#[test]
fn navigated_without_subresource_hints_round_trips() {
    let response = WireResponse {
        request_id: 7,
        reply: RendererToHost::Navigated {
            tab_id: 1,
            frame_id: 2,
            origin_id: 3,
            document_epoch: 1,
            url: "https://example.test/empty".to_string(),
            subresources: Vec::new(),
            local_storage_writes: Vec::new(),
            outbound_cross_process_messages: Vec::new(),
        },
    };

    let encoded = response
        .encode_checked()
        .expect("encode navigated without subresources");
    let decoded =
        WireResponse::decode_checked(&encoded).expect("decode navigated without subresources");
    assert_eq!(decoded, response);
}

#[test]
fn navigated_with_fetch_subresource_hint_round_trips() {
    let response = WireResponse {
        request_id: 99,
        reply: RendererToHost::Navigated {
            tab_id: 1,
            frame_id: 2,
            origin_id: 3,
            document_epoch: 5,
            url: "https://example.test/app".to_owned(),
            subresources: vec![WireSubresourceHint::get(
                WireSubresourceKind::Fetch,
                "/api/part",
            )],
            local_storage_writes: Vec::new(),
            outbound_cross_process_messages: Vec::new(),
        },
    };

    let encoded = response
        .encode_checked()
        .expect("encode navigated with fetch subresource");
    let decoded =
        WireResponse::decode_checked(&encoded).expect("decode navigated with fetch subresource");
    assert_eq!(decoded, response);
}

#[test]
fn navigated_with_post_fetch_subresource_hint_round_trips() {
    let response = WireResponse {
        request_id: 100,
        reply: RendererToHost::Navigated {
            tab_id: 1,
            frame_id: 2,
            origin_id: 3,
            document_epoch: 6,
            url: "https://example.test/app".to_owned(),
            subresources: vec![WireSubresourceHint {
                kind: WireSubresourceKind::Fetch,
                raw_url: "/api/submit".to_owned(),
                method: Some("POST".to_owned()),
                headers: vec![
                    ("content-type".to_owned(), "application/json".to_owned()),
                    ("x-csrf-token".to_owned(), "tok-123".to_owned()),
                ],
                body: Some(br#"{"item":"widget","qty":2}"#.to_vec()),
                credentials: WireCredentialsMode::SameOrigin,
                timeout_ms: None,
                request_id: Some(1),
                revalidation_etag: None,
                request_origin: None,
                iframe_slot: None,
                iframe_size: None,
            }],
            local_storage_writes: Vec::new(),
            outbound_cross_process_messages: Vec::new(),
        },
    };

    let encoded = response
        .encode_checked()
        .expect("encode navigated with post fetch subresource");
    let decoded = WireResponse::decode_checked(&encoded)
        .expect("decode navigated with post fetch subresource");
    assert_eq!(decoded, response);
}

#[test]
fn navigated_with_fetch_credentials_and_timeout_round_trips() {
    let response = WireResponse {
        request_id: 105,
        reply: RendererToHost::Navigated {
            tab_id: 1,
            frame_id: 2,
            origin_id: 3,
            document_epoch: 8,
            url: "https://example.test/app".to_owned(),
            subresources: vec![
                WireSubresourceHint {
                    kind: WireSubresourceKind::Fetch,
                    raw_url: "https://api.example.test/omit".to_owned(),
                    method: Some("GET".to_owned()),
                    headers: vec![("accept".to_owned(), "application/json".to_owned())],
                    body: None,
                    credentials: WireCredentialsMode::Omit,
                    timeout_ms: Some(100),
                    request_id: Some(2),
                    revalidation_etag: None,
                    request_origin: None,
                    iframe_slot: None,
                    iframe_size: None,
                },
                WireSubresourceHint {
                    kind: WireSubresourceKind::Fetch,
                    raw_url: "https://example.test/same-origin".to_owned(),
                    method: Some("GET".to_owned()),
                    headers: Vec::new(),
                    body: None,
                    credentials: WireCredentialsMode::SameOrigin,
                    timeout_ms: None,
                    request_id: Some(3),
                    revalidation_etag: None,
                    request_origin: None,
                    iframe_slot: None,
                    iframe_size: None,
                },
                WireSubresourceHint {
                    kind: WireSubresourceKind::Fetch,
                    raw_url: "https://api.example.test/session".to_owned(),
                    method: Some("GET".to_owned()),
                    headers: vec![("accept".to_owned(), "application/json".to_owned())],
                    body: None,
                    credentials: WireCredentialsMode::Include,
                    timeout_ms: Some(150),
                    request_id: Some(4),
                    revalidation_etag: None,
                    request_origin: None,
                    iframe_slot: None,
                    iframe_size: None,
                },
            ],
            local_storage_writes: Vec::new(),
            outbound_cross_process_messages: Vec::new(),
        },
    };

    let encoded = response
        .encode_checked()
        .expect("encode navigated with fetch credentials and timeout");
    let decoded = WireResponse::decode_checked(&encoded)
        .expect("decode navigated with fetch credentials and timeout");
    assert_eq!(decoded, response);
}

#[test]
fn credentials_mode_header_str_round_trips() {
    assert_eq!(
        WireCredentialsMode::default(),
        WireCredentialsMode::SameOrigin
    );
    for (mode, expected) in [
        (WireCredentialsMode::Omit, "omit"),
        (WireCredentialsMode::SameOrigin, "same-origin"),
        (WireCredentialsMode::Include, "include"),
    ] {
        assert_eq!(mode.as_header_str(), expected);
        assert_eq!(WireCredentialsMode::from_header_str(expected), mode);
    }
    assert_eq!(
        WireCredentialsMode::from_header_str("unknown"),
        WireCredentialsMode::SameOrigin
    );
    assert_eq!(
        WireCredentialsMode::from_header_str(""),
        WireCredentialsMode::SameOrigin
    );
}

#[test]
fn fnv1a_64_hex_matches_empty_and_known_vectors() {
    assert_eq!(fnv1a_64_hex(b""), "");
    assert_eq!(fnv1a_64_hex(b"a"), "af63dc4c8601ec8c");
    assert_eq!(fnv1a_64_hex(b"foobar"), "85944171f73967e8");
}

#[test]
fn open_url_and_navigate_local_storage_seed_round_trip() {
    let open_req = WireRequest {
        request_id: 101,
        command: HostToRenderer::OpenUrl {
            tab_id: 1,
            url: "https://example.test/".to_owned(),
            html: Some("<p>hi</p>".to_owned()),
            local_storage_seed: vec![
                ("theme".to_owned(), "dark".to_owned()),
                ("token".to_owned(), "abc".to_owned()),
            ],
        },
    };
    let encoded_open = open_req.encode_checked().expect("encode open_url");
    let decoded_open = WireRequest::decode_checked(&encoded_open).expect("decode open_url");
    assert_eq!(decoded_open, open_req);

    let nav_req = WireRequest {
        request_id: 102,
        command: HostToRenderer::Navigate {
            tab_id: 1,
            frame_id: 2,
            url: "https://example.test/next".to_owned(),
            html: None,
            local_storage_seed: vec![("draft".to_owned(), "hello".to_owned())],
        },
    };
    let encoded_nav = nav_req.encode_checked().expect("encode navigate");
    let decoded_nav = WireRequest::decode_checked(&encoded_nav).expect("decode navigate");
    assert_eq!(decoded_nav, nav_req);
}

#[test]
fn navigated_with_local_storage_writes_round_trips() {
    let response = WireResponse {
        request_id: 103,
        reply: RendererToHost::Navigated {
            tab_id: 1,
            frame_id: 2,
            origin_id: 3,
            document_epoch: 7,
            url: "https://example.test/store".to_owned(),
            subresources: Vec::new(),
            local_storage_writes: vec![
                ("theme".to_owned(), Some("light".to_owned())),
                ("obsolete".to_owned(), None),
            ],
            outbound_cross_process_messages: Vec::new(),
        },
    };

    let encoded = response
        .encode_checked()
        .expect("encode navigated with local_storage_writes");
    let decoded =
        WireResponse::decode_checked(&encoded).expect("decode navigated with local_storage_writes");
    assert_eq!(decoded, response);
}

#[test]
fn subresource_ack_with_local_storage_writes_round_trips() {
    let response = WireResponse {
        request_id: 104,
        reply: RendererToHost::SubresourceAck {
            stream_id: 9,
            credits: MAX_SUBRESOURCE_CREDITS,
            local_storage_writes: vec![
                ("async_token".to_owned(), Some("TOK-W15".to_owned())),
                ("stale_key".to_owned(), None),
            ],
            child_storage_writes: vec![(
                "https://child.example".to_owned(),
                "k".to_owned(),
                Some("v".to_owned()),
            )],
            outbound_cross_process_messages: Vec::new(),
        },
    };

    let encoded = response
        .encode_checked()
        .expect("encode subresource ack with local_storage_writes");
    let decoded = WireResponse::decode_checked(&encoded)
        .expect("decode subresource ack with local_storage_writes");
    assert_eq!(decoded, response);
}

#[test]
fn geolocation_and_permission_policy_messages_round_trip() {
    let geo_req = WireResponse {
        request_id: 201,
        reply: RendererToHost::GeolocationRequest {
            request_id: 77,
            control_generation: 3,
            origin: "https://maps.example".to_owned(),
            top_site: "https://maps.example".to_owned(),
            high_accuracy: true,
            timeout_ms: 5000,
            maximum_age_ms: 1000,
        },
    };
    let enc = geo_req
        .encode_checked()
        .expect("encode geolocation request");
    assert_eq!(
        WireResponse::decode_checked(&enc).expect("decode geolocation request"),
        geo_req
    );

    let autoplay = WireResponse {
        request_id: 202,
        reply: RendererToHost::AutoplayBlockedNotice {
            control_generation: 4,
            top_site: "https://video.example".to_owned(),
            origin: "https://cdn.video.example".to_owned(),
        },
    };
    let enc = autoplay.encode_checked().expect("encode autoplay notice");
    assert_eq!(
        WireResponse::decode_checked(&enc).expect("decode autoplay notice"),
        autoplay
    );

    let geo_resp = WireRequest {
        request_id: 203,
        command: HostToRenderer::GeolocationResponse {
            request_id: 77,
            result: WireGeolocationResult::Position {
                latitude: 3.139,
                longitude: 101.6869,
                accuracy_m: 12.5,
                timestamp_ms: 1_700_000_000_000,
            },
        },
    };
    let enc = geo_resp
        .encode_checked()
        .expect("encode geolocation response");
    assert_eq!(
        WireRequest::decode_checked(&enc).expect("decode geolocation response"),
        geo_resp
    );

    let policy = WireRequest {
        request_id: 204,
        command: HostToRenderer::PermissionPolicyUpdated {
            origin: "https://maps.example".to_owned(),
            kind: WirePermissionKind::Geolocation,
            decision: WirePermissionDecision::Allow,
        },
    };
    let enc = policy.encode_checked().expect("encode policy update");
    assert_eq!(
        WireRequest::decode_checked(&enc).expect("decode policy update"),
        policy
    );
}
