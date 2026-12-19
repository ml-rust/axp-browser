//! Consolidated integration smoke tests for `axp-browser-proto`.

use axp_browser_proto::{
    ALL_BROWSER_CAPABILITIES, OPAQUE_REF_BYTES, OpaqueRef, OpaqueRefPayload, ProtoError,
    SessionKey, axp_protocol_version,
};

#[test]
fn opaque_ref_wire_round_trip() -> Result<(), ProtoError> {
    assert_eq!(axp_protocol_version(), "1.0.0");
    assert!(ALL_BROWSER_CAPABILITIES.contains(&"browser.observe"));

    let key = SessionKey::from_bytes([0xA5; 32]);
    let payload = OpaqueRefPayload {
        session_id: 10,
        tab_id: 20,
        frame_id: 30,
        origin_id: 40,
        document_epoch: 50,
        slot_index: 99,
        slot_generation: 3,
    };
    let sealed = OpaqueRef::seal(payload, &key)?;
    assert_eq!(sealed.as_bytes().len(), OPAQUE_REF_BYTES);
    let parsed = OpaqueRef::from_slice(sealed.as_bytes())?;
    assert_eq!(parsed.open(&key)?, payload);
    Ok(())
}
