//! RFC 6455 WebSocket frame encoder (client-masked) and bounded server frame decoder.

use crate::error::NetError;
use crate::websocket::crypto::generate_mask_key;

/// RFC 6455 frame opcode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WsOpcode {
    /// Continuation frame (`0x0`).
    Continuation,
    /// UTF-8 text frame (`0x1`).
    Text,
    /// Binary payload frame (`0x2`).
    Binary,
    /// Connection close control frame (`0x8`).
    Close,
    /// Ping control frame (`0x9`).
    Ping,
    /// Pong control frame (`0xA`).
    Pong,
}

impl WsOpcode {
    const fn to_byte(self) -> u8 {
        match self {
            Self::Continuation => 0x0,
            Self::Text => 0x1,
            Self::Binary => 0x2,
            Self::Close => 0x8,
            Self::Ping => 0x9,
            Self::Pong => 0xA,
        }
    }

    const fn from_byte(byte: u8) -> Option<Self> {
        match byte {
            0x0 => Some(Self::Continuation),
            0x1 => Some(Self::Text),
            0x2 => Some(Self::Binary),
            0x8 => Some(Self::Close),
            0x9 => Some(Self::Ping),
            0xA => Some(Self::Pong),
            _ => None,
        }
    }

    const fn is_control(self) -> bool {
        matches!(self, Self::Close | Self::Ping | Self::Pong)
    }
}

/// Decoded or outbound RFC 6455 WebSocket frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WsFrame {
    /// Whether this frame is the final fragment in a message.
    pub fin: bool,
    /// Frame opcode.
    pub opcode: WsOpcode,
    /// Unmasked payload bytes.
    pub payload: Vec<u8>,
}

/// Encode a client-to-server WebSocket frame using a random CSPRNG 4-byte masking key.
pub fn encode_client_frame_random(frame: &WsFrame) -> Result<Vec<u8>, NetError> {
    let mask_key = generate_mask_key()?;
    encode_client_frame(frame, mask_key)
}

/// Encode a client-to-server WebSocket frame masked with `mask_key` (always `MASK = 1`).
pub fn encode_client_frame(frame: &WsFrame, mask_key: [u8; 4]) -> Result<Vec<u8>, NetError> {
    if frame.opcode.is_control() {
        if !frame.fin {
            return Err(NetError::Http(
                "WebSocket control frame must not be fragmented".to_owned(),
            ));
        }
        if frame.payload.len() > 125 {
            return Err(NetError::Http(
                "WebSocket control frame payload exceeds 125 bytes".to_owned(),
            ));
        }
    }

    let len = frame.payload.len();
    let mut out = Vec::with_capacity(len + 14);
    let first = if frame.fin { 0x80 } else { 0x00 } | frame.opcode.to_byte();
    out.push(first);

    if len <= 125 {
        let len_u8 = u8::try_from(len).unwrap_or(125);
        out.push(0x80 | len_u8);
    } else if len <= usize::from(u16::MAX) {
        out.push(0x80 | 126);
        let len_u16 = u16::try_from(len).unwrap_or(u16::MAX);
        out.extend_from_slice(&len_u16.to_be_bytes());
    } else {
        out.push(0x80 | 127);
        out.extend_from_slice(&(len as u64).to_be_bytes());
    }

    out.extend_from_slice(&mask_key);
    for (idx, &byte) in frame.payload.iter().enumerate() {
        out.push(byte ^ mask_key[idx % 4]);
    }
    Ok(out)
}

/// Decode a single unmasked server-to-client WebSocket frame from `buf`.
///
/// Returns `Ok(None)` when `buf` does not yet contain a complete frame.
pub fn decode_server_frame(
    buf: &[u8],
    max_frame_bytes: usize,
) -> Result<Option<(WsFrame, usize)>, NetError> {
    if buf.len() < 2 {
        return Ok(None);
    }
    let b0 = buf[0];
    let b1 = buf[1];
    if (b0 & 0x70) != 0 {
        return Err(NetError::Http(
            "WebSocket frame has non-zero reserved RSV bits".to_owned(),
        ));
    }
    if (b1 & 0x80) != 0 {
        return Err(NetError::Http(
            "WebSocket server frame must not be masked".to_owned(),
        ));
    }

    let fin = (b0 & 0x80) != 0;
    let opcode = WsOpcode::from_byte(b0 & 0x0F)
        .ok_or_else(|| NetError::Http(format!("unsupported WebSocket opcode 0x{:X}", b0 & 0x0F)))?;
    let Some((payload_len, header_len)) = parse_payload_length(b1 & 0x7F, buf)? else {
        return Ok(None);
    };

    if opcode.is_control() {
        if !fin {
            return Err(NetError::Http(
                "WebSocket control frame must not be fragmented".to_owned(),
            ));
        }
        if payload_len > 125 {
            return Err(NetError::Http(
                "WebSocket control frame payload exceeds 125 bytes".to_owned(),
            ));
        }
    }
    if payload_len > max_frame_bytes {
        return Err(NetError::ResponseTooLarge {
            limit: max_frame_bytes,
        });
    }

    let total_len = header_len
        .checked_add(payload_len)
        .ok_or(NetError::ResponseTooLarge {
            limit: max_frame_bytes,
        })?;
    if buf.len() < total_len {
        return Ok(None);
    }
    let payload = buf[header_len..total_len].to_vec();
    Ok(Some((
        WsFrame {
            fin,
            opcode,
            payload,
        },
        total_len,
    )))
}

fn parse_payload_length(marker: u8, buf: &[u8]) -> Result<Option<(usize, usize)>, NetError> {
    match marker {
        0..=125 => Ok(Some((usize::from(marker), 2))),
        126 => {
            if buf.len() < 4 {
                return Ok(None);
            }
            let len = u16::from_be_bytes([buf[2], buf[3]]);
            Ok(Some((usize::from(len), 4)))
        }
        127 => {
            if buf.len() < 10 {
                return Ok(None);
            }
            let raw = u64::from_be_bytes([
                buf[2], buf[3], buf[4], buf[5], buf[6], buf[7], buf[8], buf[9],
            ]);
            if (raw >> 63) != 0 {
                return Err(NetError::Http(
                    "WebSocket 64-bit payload length has MSB set".to_owned(),
                ));
            }
            let len = usize::try_from(raw)
                .map_err(|_| NetError::Http("WebSocket payload length exceeds usize".to_owned()))?;
            Ok(Some((len, 10)))
        }
        _ => Err(NetError::Http(
            "invalid WebSocket payload length marker".to_owned(),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_masked_client_frame_and_rejects_invalid_server_frames() -> Result<(), NetError> {
        let frame = WsFrame {
            fin: true,
            opcode: WsOpcode::Text,
            payload: b"hello".to_vec(),
        };
        let encoded = encode_client_frame(&frame, [1, 2, 3, 4])?;
        assert_eq!(encoded[0], 0x81);
        assert_eq!(encoded[1], 0x85);
        assert_eq!(&encoded[2..6], &[1, 2, 3, 4]);
        assert_eq!(
            encoded[6..]
                .iter()
                .enumerate()
                .map(|(i, b)| b ^ [1, 2, 3, 4][i % 4])
                .collect::<Vec<_>>(),
            b"hello"
        );

        // Reject RSV != 0
        assert!(decode_server_frame(&[0xC1, 0x00], 1024).is_err());
        // Reject masked server frame
        assert!(decode_server_frame(&[0x81, 0x80, 0, 0, 0, 0], 1024).is_err());
        // Reject fragmented control frame
        assert!(decode_server_frame(&[0x09, 0x00], 1024).is_err());
        // Reject control frame > 125
        assert!(decode_server_frame(&[0x89, 126, 0, 126], 1024).is_err());
        // Reject payload > max_frame_bytes
        assert_eq!(
            decode_server_frame(&[0x82, 0x05, 1, 2, 3, 4, 5], 4),
            Err(NetError::ResponseTooLarge { limit: 4 })
        );
        // Valid unmasked server frame
        let decoded = decode_server_frame(&[0x81, 0x02, b'o', b'k'], 1024)?;
        assert_eq!(
            decoded,
            Some((
                WsFrame {
                    fin: true,
                    opcode: WsOpcode::Text,
                    payload: b"ok".to_vec(),
                },
                4
            ))
        );
        Ok(())
    }
}
