//! ECDSA P-256 (`SHA-256`) key generation, signing, verification, and scalar extraction.

use boa_engine::{Context, JsResult};
use ring::rand::SystemRandom;
use ring::signature::{
    ECDSA_P256_SHA256_FIXED, ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair,
    UnparsedPublicKey,
};

use crate::js::web_apis::make_dom_exception_error;

/// Generated P-256 key material `(pkcs8_der, sec1_uncompressed_pub, raw_d)`.
pub(super) type GeneratedP256Keypair = (Vec<u8>, Vec<u8>, Option<Vec<u8>>);

/// Generate a fresh ECDSA P-256 keypair returning `(pkcs8_der, sec1_uncompressed_pub, raw_d)`.
pub(super) fn generate_p256_keypair(context: &mut Context) -> JsResult<GeneratedP256Keypair> {
    let rng = SystemRandom::new();
    let doc =
        EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng).map_err(|_| {
            make_dom_exception_error(context, "ECDSA key generation failed", "OperationError")
        })?;
    let pkcs8 = doc.as_ref().to_vec();
    let pair =
        EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &pkcs8, &rng).map_err(|_| {
            make_dom_exception_error(context, "ECDSA keypair parse failed", "OperationError")
        })?;
    let pub_raw = pair.public_key().as_ref().to_vec();
    let d_raw = extract_p256_d_from_pkcs8(&pkcs8);
    Ok((pkcs8, pub_raw, d_raw))
}

/// Sign `data` using an ECDSA P-256 private key (PKCS#8 or raw `(d, pub_raw)`).
pub(super) fn sign_p256(
    pkcs8: Option<&[u8]>,
    d_raw: Option<&[u8]>,
    pub_raw: &[u8],
    data: &[u8],
    context: &mut Context,
) -> JsResult<Vec<u8>> {
    let rng = SystemRandom::new();
    let pair = if let Some(der) = pkcs8 {
        EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, der, &rng).map_err(|_| {
            make_dom_exception_error(context, "invalid ECDSA PKCS#8 key", "DataError")
        })?
    } else if let Some(d) = d_raw {
        EcdsaKeyPair::from_private_key_and_public_key(
            &ECDSA_P256_SHA256_FIXED_SIGNING,
            d,
            pub_raw,
            &rng,
        )
        .map_err(|_| make_dom_exception_error(context, "invalid ECDSA JWK key", "DataError"))?
    } else {
        return Err(make_dom_exception_error(
            context,
            "ECDSA private key missing",
            "DataError",
        ));
    };
    let sig = pair
        .sign(&rng, data)
        .map_err(|_| make_dom_exception_error(context, "ECDSA signing failed", "OperationError"))?;
    Ok(sig.as_ref().to_vec())
}

/// Verify an ECDSA P-256 fixed (`r || s`) SHA-256 signature over `data`.
pub(super) fn verify_p256(pub_raw: &[u8], sig: &[u8], data: &[u8]) -> bool {
    UnparsedPublicKey::new(&ECDSA_P256_SHA256_FIXED, pub_raw)
        .verify(data, sig)
        .is_ok()
}

/// Extract `(x, y)` 32-byte coordinates from an uncompressed SEC1 P-256 point (`0x04 || x || y`).
pub(super) fn p256_pub_coords(pub_raw: &[u8]) -> Option<(&[u8], &[u8])> {
    if pub_raw.len() != 65 || pub_raw[0] != 0x04 {
        return None;
    }
    Some((&pub_raw[1..33], &pub_raw[33..65]))
}

/// Build an uncompressed SEC1 P-256 point (`0x04 || x || y`) from 32-byte coordinates.
pub(super) fn p256_pub_from_coords(x: &[u8], y: &[u8]) -> Option<Vec<u8>> {
    if x.len() != 32 || y.len() != 32 {
        return None;
    }
    let mut out = Vec::with_capacity(65);
    out.push(0x04);
    out.extend_from_slice(x);
    out.extend_from_slice(y);
    Some(out)
}

/// Extract the 32-byte P-256 private scalar `d` from a `ring`-generated PKCS#8 v2 document.
fn extract_p256_d_from_pkcs8(pkcs8: &[u8]) -> Option<Vec<u8>> {
    // Inside RFC 5915 ECPrivateKey: `0x02 0x01 0x01` (version=1) followed by `0x04 0x20 <32-byte d>`.
    const MARKER: [u8; 5] = [0x02, 0x01, 0x01, 0x04, 0x20];
    let pos = pkcs8.windows(MARKER.len()).position(|w| w == MARKER)?;
    let start = pos + MARKER.len();
    pkcs8.get(start..start + 32).map(|s| s.to_vec())
}
