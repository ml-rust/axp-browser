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
            idb_ops: Vec::new(),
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
            idb_ops: Vec::new(),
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
            idb_ops: Vec::new(),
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
            idb_ops: Vec::new(),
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
            idb_ops: Vec::new(),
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
            idb_seed: Vec::new(),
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
            idb_seed: Vec::new(),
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
            idb_ops: Vec::new(),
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
            idb_ops: Vec::new(),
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

#[test]
fn realtime_event_and_command_round_trip() {
    assert_eq!(MAX_REALTIME_COMMANDS_PER_TICK, 64);
    assert_eq!(MAX_IDB_OPS_PER_REPLY, 128);
    assert_eq!(MAX_IDB_SEED_DBS, 32);

    let events = vec![
        WireRealtimeEvent::WsOpened {
            ws_id: 1,
            protocol: "chat.v1".to_owned(),
        },
        WireRealtimeEvent::WsMessageText {
            ws_id: 1,
            text: "hello".to_owned(),
        },
        WireRealtimeEvent::WsMessageBinary {
            ws_id: 1,
            data: vec![0, 1, 2, 255],
        },
        WireRealtimeEvent::WsClosed {
            ws_id: 1,
            code: 1000,
            reason: "normal".to_owned(),
            was_clean: true,
        },
        WireRealtimeEvent::WsError {
            ws_id: 1,
            message: "reset".to_owned(),
        },
    ];
    for (i, event) in events.into_iter().enumerate() {
        let req = WireRequest {
            request_id: 300 + i as u64,
            command: HostToRenderer::RealtimeEvent { frame_id: 9, event },
        };
        let enc = req.encode_checked().expect("encode realtime event");
        assert_eq!(
            WireRequest::decode_checked(&enc).expect("decode realtime event"),
            req
        );
    }

    let commands = vec![
        WireRealtimeCommand::WsOpen {
            ws_id: 2,
            url: "wss://example.test/ws".to_owned(),
            protocols: vec!["chat.v1".to_owned(), "json".to_owned()],
        },
        WireRealtimeCommand::WsSendText {
            ws_id: 2,
            text: "ping".to_owned(),
        },
        WireRealtimeCommand::WsSendBinary {
            ws_id: 2,
            data: vec![9, 8, 7],
        },
        WireRealtimeCommand::WsClose {
            ws_id: 2,
            code: Some(1001),
            reason: "leaving".to_owned(),
        },
    ];
    let resp = WireResponse {
        request_id: 350,
        reply: RendererToHost::TickFrameResult {
            frame_id: 9,
            pending_subresources: Vec::new(),
            pending_timers: 1,
            pending_raf: 0,
            mutation_seq: 42,
            next_due_ms: Some(16),
            last_script_error: None,
            navigate_url: None,
            navigate_replace: false,
            cancelled_fetch_ids: Vec::new(),
            cookie_writes: Vec::new(),
            child_storage_writes: Vec::new(),
            outbound_cross_process_messages: Vec::new(),
            realtime_commands: commands,
            idb_ops: Vec::new(),
        },
    };
    let enc = resp.encode_checked().expect("encode tick frame result");
    assert_eq!(
        WireResponse::decode_checked(&enc).expect("decode tick frame result"),
        resp
    );
}

#[test]
fn idb_seed_and_ops_round_trip() {
    let seed = WireIdbDbSeed {
        name: "app-db".to_owned(),
        version: 3,
        stores: vec![("items".to_owned(), br#"{"keyPath":"id"}"#.to_vec())],
        records: vec![(
            "items".to_owned(),
            "\"k1\"".to_owned(),
            br#"{"id":"k1","v":1}"#.to_vec(),
        )],
    };
    let open_child = WireRequest {
        request_id: 400,
        command: HostToRenderer::OpenChildFrame {
            tab_id: 1,
            child_frame_id: 2,
            parent_frame_id: 1,
            top_frame_id: 1,
            parent_length: 1,
            viewport_width: 320,
            viewport_height: 240,
            referrer: "https://example.test/".to_owned(),
            url: "https://child.example.test/".to_owned(),
            html: "<p>child</p>".to_owned(),
            local_storage_seed: Vec::new(),
            idb_seed: vec![seed],
        },
    };
    let enc = open_child.encode_checked().expect("encode open child");
    assert_eq!(
        WireRequest::decode_checked(&enc).expect("decode open child"),
        open_child
    );

    let ops = vec![
        WireIdbOp::OpenDb {
            name: "app-db".to_owned(),
            version: 3,
        },
        WireIdbOp::CreateStore {
            db: "app-db".to_owned(),
            store: "items".to_owned(),
            schema_json: br#"{"keyPath":"id"}"#.to_vec(),
        },
        WireIdbOp::Put {
            db: "app-db".to_owned(),
            store: "items".to_owned(),
            key: "\"k2\"".to_owned(),
            value: br#"{"id":"k2"}"#.to_vec(),
        },
        WireIdbOp::Delete {
            db: "app-db".to_owned(),
            store: "items".to_owned(),
            key: "\"k1\"".to_owned(),
        },
        WireIdbOp::ClearStore {
            db: "app-db".to_owned(),
            store: "items".to_owned(),
        },
        WireIdbOp::DeleteDb {
            name: "old-db".to_owned(),
        },
    ];
    let nav_resp = WireResponse {
        request_id: 401,
        reply: RendererToHost::Navigated {
            tab_id: 1,
            frame_id: 2,
            origin_id: 3,
            document_epoch: 1,
            url: "https://child.example.test/".to_owned(),
            subresources: Vec::new(),
            local_storage_writes: Vec::new(),
            outbound_cross_process_messages: Vec::new(),
            idb_ops: ops,
        },
    };
    let enc = nav_resp.encode_checked().expect("encode navigated idb ops");
    assert_eq!(
        WireResponse::decode_checked(&enc).expect("decode navigated idb ops"),
        nav_resp
    );
}
