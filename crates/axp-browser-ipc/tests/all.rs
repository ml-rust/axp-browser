//! Consolidated integration smoke tests for `axp-browser-ipc`.

use axp_browser_ipc::{FrameHeader, Handshake, IpcError, MessageTag};

#[test]
fn handshake_and_frame_header_round_trip() -> Result<(), IpcError> {
    let handshake = Handshake::new("0.1.0", "renderer");
    let payload = handshake.encode()?;
    let header = FrameHeader::new(payload.len(), MessageTag::Handshake, 0)?;
    let decoded_header = FrameHeader::decode(header.encode(), 0)?;
    assert_eq!(decoded_header.tag, MessageTag::Handshake);
    assert_eq!(decoded_header.payload_len as usize, payload.len());

    let decoded_handshake = Handshake::decode_checked(&payload)?;
    decoded_handshake.check_against("0.1.0", "renderer")?;
    Ok(())
}
