//! LAN peer-to-peer pairing sync backend with authenticated encrypted envelopes.

use std::collections::BTreeMap;
use std::fmt;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ring::aead::{Aad, CHACHA20_POLY1305, LessSafeKey, Nonce, UnboundKey};
use ring::hkdf::{HKDF_SHA256, KeyType, Salt};
use ring::hmac;
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::backend::SyncBackend;
use crate::crypto::{
    EncryptedSegment, SYNC_KEY_LEN, SYNC_NONCE_LEN, validate_device_id, validate_profile_id,
};
use crate::error::SyncError;

/// Length in bytes of a LAN pairing secret code (128 bits).
pub const PAIRING_CODE_LEN: usize = 16;

/// Domain-separation salt used for HKDF-SHA256 LAN pairing key derivation.
pub const LAN_PAIR_HKDF_SALT: &[u8] = b"axp-lan-pair-v1";

const DEFAULT_TIMEOUT_SECS: u64 = 10;
const MAX_FRAME_BYTES: usize = 16 * 1024 * 1024;
const MAX_SERVER_SEGMENTS: usize = 10_000;
const LAN_PAIR_AAD: &[u8] = b"axp-lan-pair-envelope-v1";

/// Short-lived shared pairing code used to authenticate LAN sync peers.
///
/// Key material is zeroized on drop and redacted in `Debug` output.
#[derive(Clone)]
pub struct PairingCode {
    bytes: Zeroizing<[u8; PAIRING_CODE_LEN]>,
}

impl fmt::Debug for PairingCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("PairingCode").field(&"[REDACTED]").finish()
    }
}

impl PairingCode {
    /// Generates a fresh 128-bit pairing code using OS randomness.
    pub fn generate() -> Result<Self, SyncError> {
        let mut raw = Zeroizing::new([0u8; PAIRING_CODE_LEN]);
        getrandom::fill(&mut *raw).map_err(|err| SyncError::Crypto(err.to_string()))?;
        Ok(Self { bytes: raw })
    }

    /// Constructs a pairing code from raw 16-byte secret material.
    pub fn from_bytes(bytes: [u8; PAIRING_CODE_LEN]) -> Self {
        Self {
            bytes: Zeroizing::new(bytes),
        }
    }

    /// Returns a read-only view of the raw pairing code bytes.
    pub fn as_bytes(&self) -> &[u8; PAIRING_CODE_LEN] {
        &self.bytes
    }

    /// Encodes the pairing code as lowercase hex wrapped in [`Zeroizing`].
    pub fn to_hex(&self) -> Zeroizing<String> {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        let mut out = Zeroizing::new(String::with_capacity(PAIRING_CODE_LEN * 2));
        for &byte in self.bytes.iter() {
            out.push(char::from(HEX[usize::from(byte >> 4)]));
            out.push(char::from(HEX[usize::from(byte & 0x0f)]));
        }
        out
    }

    /// Decodes a pairing code from a 32-character hex string.
    pub fn from_hex(hex: &str) -> Result<Self, SyncError> {
        if hex.len() != PAIRING_CODE_LEN * 2 {
            return Err(SyncError::InvalidKey(
                "pairing code hex must be 32 characters".to_owned(),
            ));
        }
        let mut bytes = Zeroizing::new([0u8; PAIRING_CODE_LEN]);
        let raw = hex.as_bytes();
        for (idx, dst) in bytes.iter_mut().enumerate() {
            let hi = decode_hex_nibble(raw[idx * 2])?;
            let lo = decode_hex_nibble(raw[idx * 2 + 1])?;
            *dst = (hi << 4) | lo;
        }
        Ok(Self { bytes })
    }
}

fn decode_hex_nibble(b: u8) -> Result<u8, SyncError> {
    match b {
        b'0'..=b'9' => Ok(b - b'0'),
        b'a'..=b'f' => Ok(b - b'a' + 10),
        b'A'..=b'F' => Ok(b - b'A' + 10),
        _ => Err(SyncError::InvalidKey(
            "invalid hex character in pairing code".to_owned(),
        )),
    }
}

struct DerivedKeyLen;

impl KeyType for DerivedKeyLen {
    fn len(&self) -> usize {
        SYNC_KEY_LEN
    }
}

struct LanPairKeys {
    hmac_key: hmac::Key,
    aead_key: Zeroizing<[u8; SYNC_KEY_LEN]>,
}

fn derive_lan_pair_keys(code: &PairingCode) -> Result<LanPairKeys, SyncError> {
    let salt = Salt::new(HKDF_SHA256, LAN_PAIR_HKDF_SALT);
    let prk = salt.extract(code.as_bytes());

    let mut mac_bytes = Zeroizing::new([0u8; SYNC_KEY_LEN]);
    prk.expand(&[b"hmac"], DerivedKeyLen)
        .map_err(|_| SyncError::Crypto("LAN pair HKDF expand failed for HMAC key".to_owned()))?
        .fill(&mut *mac_bytes)
        .map_err(|_| SyncError::Crypto("LAN pair HKDF fill failed for HMAC key".to_owned()))?;

    let mut aead_bytes = Zeroizing::new([0u8; SYNC_KEY_LEN]);
    prk.expand(&[b"aead"], DerivedKeyLen)
        .map_err(|_| SyncError::Crypto("LAN pair HKDF expand failed for AEAD key".to_owned()))?
        .fill(&mut *aead_bytes)
        .map_err(|_| SyncError::Crypto("LAN pair HKDF fill failed for AEAD key".to_owned()))?;

    Ok(LanPairKeys {
        hmac_key: hmac::Key::new(hmac::HMAC_SHA256, &*mac_bytes),
        aead_key: aead_bytes,
    })
}

/// Authenticated encrypted wire envelope exchanged over LAN pairing sockets.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LanPairEnvelope {
    /// Fresh 96-bit ChaCha20-Poly1305 nonce.
    pub nonce: [u8; SYNC_NONCE_LEN],
    /// Ciphertext bytes with trailing 16-byte Poly1305 authentication tag.
    pub ciphertext: Vec<u8>,
    /// HMAC-SHA256 tag over `nonce || ciphertext` derived from the pairing code.
    pub mac: Vec<u8>,
}

impl LanPairEnvelope {
    /// Encrypts `plaintext` and attaches an HMAC-SHA256 authentication tag.
    pub fn seal(code: &PairingCode, plaintext: &[u8]) -> Result<Self, SyncError> {
        let keys = derive_lan_pair_keys(code)?;
        let mut nonce_bytes = [0u8; SYNC_NONCE_LEN];
        getrandom::fill(&mut nonce_bytes).map_err(|err| SyncError::Crypto(err.to_string()))?;

        let unbound = UnboundKey::new(&CHACHA20_POLY1305, &*keys.aead_key)
            .map_err(|_| SyncError::InvalidKey("failed to initialize LAN AEAD key".to_owned()))?;
        let aead = LessSafeKey::new(unbound);

        let mut in_out = Zeroizing::new(plaintext.to_vec());
        aead.seal_in_place_append_tag(
            Nonce::assume_unique_for_key(nonce_bytes),
            Aad::from(LAN_PAIR_AAD),
            &mut *in_out,
        )
        .map_err(|_| SyncError::Crypto("LAN pair encryption failed".to_owned()))?;
        let ciphertext = std::mem::take(&mut *in_out);
        let mac = compute_mac(&keys.hmac_key, &nonce_bytes, &ciphertext);

        Ok(Self {
            nonce: nonce_bytes,
            ciphertext,
            mac,
        })
    }

    /// Verifies the HMAC-SHA256 tag in constant time and decrypts the envelope.
    pub fn open(&self, code: &PairingCode) -> Result<Zeroizing<Vec<u8>>, SyncError> {
        let keys = derive_lan_pair_keys(code)?;
        let mac_input = build_mac_input(&self.nonce, &self.ciphertext);
        hmac::verify(&keys.hmac_key, &mac_input, &self.mac)
            .map_err(|_| SyncError::Crypto("LAN pair HMAC verification failed".to_owned()))?;

        let unbound = UnboundKey::new(&CHACHA20_POLY1305, &*keys.aead_key)
            .map_err(|_| SyncError::InvalidKey("failed to initialize LAN AEAD key".to_owned()))?;
        let aead = LessSafeKey::new(unbound);

        let mut buf = Zeroizing::new(self.ciphertext.clone());
        let plain_len = aead
            .open_in_place(
                Nonce::assume_unique_for_key(self.nonce),
                Aad::from(LAN_PAIR_AAD),
                &mut buf,
            )
            .map_err(|_| SyncError::Crypto("LAN pair decryption failed".to_owned()))?
            .len();
        buf.truncate(plain_len);
        Ok(buf)
    }
}

fn build_mac_input(nonce: &[u8; SYNC_NONCE_LEN], ciphertext: &[u8]) -> Vec<u8> {
    let mut input = Vec::with_capacity(nonce.len() + ciphertext.len());
    input.extend_from_slice(nonce);
    input.extend_from_slice(ciphertext);
    input
}

fn compute_mac(key: &hmac::Key, nonce: &[u8; SYNC_NONCE_LEN], ciphertext: &[u8]) -> Vec<u8> {
    let input = build_mac_input(nonce, ciphertext);
    hmac::sign(key, &input).as_ref().to_vec()
}

#[derive(Serialize, Deserialize)]
enum LanPairRequest {
    Push {
        segment: EncryptedSegment,
    },
    Pull {
        profile_id: String,
        cursors: BTreeMap<String, u64>,
    },
}

#[derive(Serialize, Deserialize)]
enum LanPairResponse {
    Ok,
    Segments { segments: Vec<EncryptedSegment> },
    Error { message: String },
}

/// TCP server receiving and serving authenticated LAN pairing sync segments.
pub struct LanPairServer {
    listener: TcpListener,
    pairing_code: PairingCode,
    segments: Arc<Mutex<Vec<EncryptedSegment>>>,
    timeout: Duration,
}

impl LanPairServer {
    /// Binds a LAN pairing sync server on `addr` protected by `pairing_code`.
    pub fn bind(addr: SocketAddr, pairing_code: PairingCode) -> Result<Self, SyncError> {
        let listener = TcpListener::bind(addr)?;
        Ok(Self {
            listener,
            pairing_code,
            segments: Arc::new(Mutex::new(Vec::new())),
            timeout: Duration::from_secs(DEFAULT_TIMEOUT_SECS),
        })
    }

    /// Returns the local socket address bound by this server.
    pub fn local_addr(&self) -> Result<SocketAddr, SyncError> {
        Ok(self.listener.local_addr()?)
    }

    /// Sets the per-connection socket read/write timeout.
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Accepts and handles a single client connection.
    pub fn accept_one(&self) -> Result<(), SyncError> {
        let (mut stream, _) = self.listener.accept()?;
        stream.set_read_timeout(Some(self.timeout))?;
        stream.set_write_timeout(Some(self.timeout))?;
        self.handle_connection(&mut stream)
    }

    fn handle_connection(&self, stream: &mut TcpStream) -> Result<(), SyncError> {
        let req_envelope = read_envelope(stream)?;
        let req_bytes = req_envelope.open(&self.pairing_code)?;
        let request: LanPairRequest = serde_json::from_slice(&req_bytes)?;
        let response = self.process_request(request);
        let resp_bytes = Zeroizing::new(serde_json::to_vec(&response)?);
        let resp_envelope = LanPairEnvelope::seal(&self.pairing_code, &resp_bytes)?;
        write_envelope(stream, &resp_envelope)
    }

    fn process_request(&self, request: LanPairRequest) -> LanPairResponse {
        match request {
            LanPairRequest::Push { segment } => {
                if let Err(err) = validate_profile_id(&segment.profile_id) {
                    return LanPairResponse::Error {
                        message: err.to_string(),
                    };
                }
                if let Err(err) = validate_device_id(&segment.device_id) {
                    return LanPairResponse::Error {
                        message: err.to_string(),
                    };
                }
                match self.segments.lock() {
                    Ok(mut guard) => {
                        let is_dup = guard.iter().any(|existing| {
                            existing.profile_id == segment.profile_id
                                && existing.device_id == segment.device_id
                                && existing.segment_seq == segment.segment_seq
                        });
                        if is_dup {
                            return LanPairResponse::Ok;
                        }
                        if guard.len() >= MAX_SERVER_SEGMENTS {
                            return LanPairResponse::Error {
                                message: format!(
                                    "LAN pair server segment limit ({MAX_SERVER_SEGMENTS}) reached"
                                ),
                            };
                        }
                        guard.push(segment);
                        LanPairResponse::Ok
                    }
                    Err(_) => LanPairResponse::Error {
                        message: "LAN pair server store poisoned".to_owned(),
                    },
                }
            }
            LanPairRequest::Pull {
                profile_id,
                cursors,
            } => {
                if let Err(err) = validate_profile_id(&profile_id) {
                    return LanPairResponse::Error {
                        message: err.to_string(),
                    };
                }
                match self.segments.lock() {
                    Ok(guard) => {
                        let segments = filter_and_sort_segments(&guard, &profile_id, &cursors);
                        LanPairResponse::Segments { segments }
                    }
                    Err(_) => LanPairResponse::Error {
                        message: "LAN pair server store poisoned".to_owned(),
                    },
                }
            }
        }
    }
}

/// Sync backend communicating with a [`LanPairServer`] using encrypted envelopes.
pub struct LanPairBackend {
    addr: SocketAddr,
    pairing_code: PairingCode,
    timeout: Duration,
}

impl LanPairBackend {
    /// Creates a client backend targeting `addr` with the shared `pairing_code`.
    pub fn new(addr: SocketAddr, pairing_code: PairingCode) -> Self {
        Self {
            addr,
            pairing_code,
            timeout: Duration::from_secs(DEFAULT_TIMEOUT_SECS),
        }
    }

    /// Sets the socket connect, read, and write timeout.
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    fn exchange(&self, request: &LanPairRequest) -> Result<LanPairResponse, SyncError> {
        let mut stream = TcpStream::connect_timeout(&self.addr, self.timeout).map_err(|err| {
            SyncError::Backend {
                message: format!("LAN pair connect failed: {err}"),
            }
        })?;
        stream.set_read_timeout(Some(self.timeout))?;
        stream.set_write_timeout(Some(self.timeout))?;

        let req_bytes = Zeroizing::new(serde_json::to_vec(request)?);
        let req_env = LanPairEnvelope::seal(&self.pairing_code, &req_bytes)?;
        write_envelope(&mut stream, &req_env)?;

        let resp_env = read_envelope(&mut stream)?;
        let resp_bytes = resp_env.open(&self.pairing_code)?;
        let response: LanPairResponse = serde_json::from_slice(&resp_bytes)?;
        Ok(response)
    }
}

impl SyncBackend for LanPairBackend {
    fn push_segment(&self, segment: &EncryptedSegment) -> Result<(), SyncError> {
        validate_profile_id(&segment.profile_id)?;
        validate_device_id(&segment.device_id)?;

        let response = self.exchange(&LanPairRequest::Push {
            segment: segment.clone(),
        })?;
        match response {
            LanPairResponse::Ok => Ok(()),
            LanPairResponse::Error { message } => Err(SyncError::Backend { message }),
            LanPairResponse::Segments { .. } => Err(SyncError::Backend {
                message: "unexpected segments response for push".to_owned(),
            }),
        }
    }

    fn pull_segments_since(
        &self,
        profile_id: &str,
        cursors: &BTreeMap<String, u64>,
    ) -> Result<Vec<EncryptedSegment>, SyncError> {
        validate_profile_id(profile_id)?;

        let response = self.exchange(&LanPairRequest::Pull {
            profile_id: profile_id.to_owned(),
            cursors: cursors.clone(),
        })?;
        match response {
            LanPairResponse::Segments { segments } => {
                for segment in &segments {
                    if segment.profile_id != profile_id {
                        return Err(SyncError::CorruptSegment {
                            reason: format!(
                                "LAN pair segment profile mismatch: expected `{profile_id}`, got `{}`",
                                segment.profile_id
                            ),
                        });
                    }
                    validate_device_id(&segment.device_id)?;
                }
                Ok(filter_and_sort_segments(&segments, profile_id, cursors))
            }
            LanPairResponse::Error { message } => Err(SyncError::Backend { message }),
            LanPairResponse::Ok => Err(SyncError::Backend {
                message: "unexpected ok response for pull".to_owned(),
            }),
        }
    }
}

fn filter_and_sort_segments(
    source: &[EncryptedSegment],
    profile_id: &str,
    cursors: &BTreeMap<String, u64>,
) -> Vec<EncryptedSegment> {
    let mut out: Vec<EncryptedSegment> = source
        .iter()
        .filter(|seg| {
            let after_seq = cursors.get(&seg.device_id).copied().unwrap_or(0);
            seg.profile_id == profile_id && seg.segment_seq > after_seq
        })
        .cloned()
        .collect();
    out.sort_by(|a, b| {
        a.segment_seq
            .cmp(&b.segment_seq)
            .then_with(|| a.device_id.cmp(&b.device_id))
    });
    out
}

fn write_envelope(stream: &mut TcpStream, envelope: &LanPairEnvelope) -> Result<(), SyncError> {
    let encoded = serde_json::to_vec(envelope)?;
    if encoded.len() > MAX_FRAME_BYTES {
        return Err(SyncError::Backend {
            message: format!("LAN pair frame exceeds limit ({} bytes)", encoded.len()),
        });
    }
    let len = u32::try_from(encoded.len()).map_err(|_| SyncError::Backend {
        message: "LAN pair frame length overflow".to_owned(),
    })?;
    stream.write_all(&len.to_be_bytes())?;
    stream.write_all(&encoded)?;
    stream.flush()?;
    Ok(())
}

fn read_envelope(stream: &mut TcpStream) -> Result<LanPairEnvelope, SyncError> {
    let mut len_buf = [0u8; 4];
    stream.read_exact(&mut len_buf)?;
    let frame_len =
        usize::try_from(u32::from_be_bytes(len_buf)).map_err(|_| SyncError::Backend {
            message: "LAN pair frame length conversion failed".to_owned(),
        })?;
    if frame_len == 0 || frame_len > MAX_FRAME_BYTES {
        return Err(SyncError::Backend {
            message: format!("invalid LAN pair frame length {frame_len}"),
        });
    }
    let mut buf = vec![0u8; frame_len];
    stream.read_exact(&mut buf)?;
    let envelope: LanPairEnvelope = serde_json::from_slice(&buf)?;
    Ok(envelope)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dummy_segment(profile_id: &str, device_id: &str, segment_seq: u64) -> EncryptedSegment {
        EncryptedSegment {
            schema_ver: 1,
            profile_id: profile_id.to_owned(),
            device_id: device_id.to_owned(),
            segment_seq,
            nonce: [0u8; SYNC_NONCE_LEN],
            ciphertext: Vec::new(),
        }
    }

    #[test]
    fn server_deduplicates_and_bounds_segments() {
        let code = PairingCode::from_bytes([7u8; PAIRING_CODE_LEN]);
        let server = LanPairServer::bind("127.0.0.1:0".parse().expect("addr"), code).expect("bind");

        let seg = dummy_segment("default", "dev1", 1);
        assert!(matches!(
            server.process_request(LanPairRequest::Push {
                segment: seg.clone()
            }),
            LanPairResponse::Ok
        ));
        assert!(matches!(
            server.process_request(LanPairRequest::Push { segment: seg }),
            LanPairResponse::Ok
        ));
        assert_eq!(server.segments.lock().expect("lock").len(), 1);

        {
            let mut guard = server.segments.lock().expect("lock");
            for seq in 2..=MAX_SERVER_SEGMENTS as u64 {
                guard.push(dummy_segment("default", "dev1", seq));
            }
            assert_eq!(guard.len(), MAX_SERVER_SEGMENTS);
        }

        let extra = dummy_segment("default", "dev1", (MAX_SERVER_SEGMENTS + 1) as u64);
        assert!(matches!(
            server.process_request(LanPairRequest::Push { segment: extra }),
            LanPairResponse::Error { .. }
        ));
    }
}
