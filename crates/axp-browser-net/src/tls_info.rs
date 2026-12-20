//! Pure-Rust bounded DER/X.509 certificate metadata extractor for `rustls` sessions.

use std::net::{Ipv4Addr, Ipv6Addr};

use axp_browser_proto::TlsCertSummary;
use rustls::{ClientConnection, ProtocolVersion};
use sha2::{Digest, Sha256};

const TAG_INTEGER: u8 = 0x02;
const TAG_OCTET_STRING: u8 = 0x04;
const TAG_OID: u8 = 0x06;
const TAG_UTF8_STRING: u8 = 0x0c;
const TAG_PRINTABLE_STRING: u8 = 0x13;
const TAG_IA5_STRING: u8 = 0x16;
const TAG_UTC_TIME: u8 = 0x17;
const TAG_GENERALIZED_TIME: u8 = 0x18;
const TAG_SEQUENCE: u8 = 0x30;
const TAG_SET: u8 = 0x31;
const TAG_CTX_VERSION: u8 = 0xa0;
const TAG_CTX_EXTENSIONS: u8 = 0xa3;
const TAG_SAN_DNS: u8 = 0x82;
const TAG_SAN_IP: u8 = 0x87;

const OID_CN: &[u8] = &[0x55, 0x04, 0x03];
const OID_ORG: &[u8] = &[0x55, 0x04, 0x0a];
const OID_SAN: &[u8] = &[0x55, 0x1d, 0x11];

const MAX_DER_DEPTH: usize = 16;

#[derive(Clone, Copy)]
struct Tlv<'a> {
    tag: u8,
    full: &'a [u8],
    value: &'a [u8],
}

/// Extract a [`TlsCertSummary`] from an established `rustls::ClientConnection`.
///
/// Returns `None` if no peer leaf certificate is present or if the leaf DER bytes
/// cannot be parsed cleanly.
#[must_use]
pub fn extract_tls_summary(conn: &ClientConnection) -> Option<TlsCertSummary> {
    let leaf = conn.peer_certificates()?.first()?;
    let protocol = conn
        .protocol_version()
        .map_or_else(|| "unknown".to_owned(), format_protocol_version);
    let cipher_suite = conn
        .negotiated_cipher_suite()
        .map_or_else(|| "unknown".to_owned(), |cs| format!("{:?}", cs.suite()));
    parse_x509_der(leaf.as_ref(), protocol, cipher_suite)
}

/// Parse a DER-encoded X.509 certificate into a [`TlsCertSummary`].
///
/// Fails closed to `None` on truncated, malformed, or excessively nested DER input.
#[must_use]
pub fn parse_x509_der(
    der: &[u8],
    protocol: String,
    cipher_suite: String,
) -> Option<TlsCertSummary> {
    let (cert_tlv, _) = read_tlv(der, 0)?;
    if cert_tlv.tag != TAG_SEQUENCE {
        return None;
    }
    let (tbs_tlv, _) = read_tlv(cert_tlv.value, 0)?;
    if tbs_tlv.tag != TAG_SEQUENCE {
        return None;
    }

    let mut cursor = 0usize;
    let first = read_tlv(tbs_tlv.value, cursor)?;
    // Optional explicit [0] version tag.
    if first.0.tag == TAG_CTX_VERSION {
        cursor = first.1;
    }

    // serialNumber
    let (serial, next) = read_tlv(tbs_tlv.value, cursor)?;
    if serial.tag != TAG_INTEGER {
        return None;
    }
    cursor = next;

    // signature AlgorithmIdentifier
    let (sig_alg, next) = read_tlv(tbs_tlv.value, cursor)?;
    if sig_alg.tag != TAG_SEQUENCE {
        return None;
    }
    cursor = next;

    // issuer Name
    let (issuer_tlv, next) = read_tlv(tbs_tlv.value, cursor)?;
    if issuer_tlv.tag != TAG_SEQUENCE {
        return None;
    }
    let issuer = parse_issuer_name(issuer_tlv.value);
    cursor = next;

    // validity SEQUENCE { notBefore, notAfter }
    let (validity_tlv, next) = read_tlv(tbs_tlv.value, cursor)?;
    if validity_tlv.tag != TAG_SEQUENCE {
        return None;
    }
    let (not_before, not_after) = parse_validity(validity_tlv.value);
    cursor = next;

    // subject Name
    let (subject_tlv, next) = read_tlv(tbs_tlv.value, cursor)?;
    if subject_tlv.tag != TAG_SEQUENCE {
        return None;
    }
    let subject_cn = find_dn_attr(subject_tlv.value, OID_CN);
    cursor = next;

    // subjectPublicKeyInfo
    let (spki_tlv, next) = read_tlv(tbs_tlv.value, cursor)?;
    if spki_tlv.tag != TAG_SEQUENCE {
        return None;
    }
    let spki_sha256 = sha256_lower_hex(spki_tlv.full);
    cursor = next;

    // Scan remaining optional fields for [3] extensions.
    let mut sans = Vec::new();
    while cursor < tbs_tlv.value.len() {
        let (field_tlv, next_pos) = read_tlv(tbs_tlv.value, cursor)?;
        if field_tlv.tag == TAG_CTX_EXTENSIONS {
            sans = parse_san_extension(field_tlv.value);
            break;
        }
        cursor = next_pos;
    }

    Some(TlsCertSummary {
        subject_cn,
        sans,
        issuer,
        not_before,
        not_after,
        spki_sha256,
        protocol,
        cipher_suite,
    })
}

fn read_tlv(data: &[u8], offset: usize) -> Option<(Tlv<'_>, usize)> {
    let tag = *data.get(offset)?;
    let len_byte = *data.get(offset.checked_add(1)?)?;
    let (len, header_len) = if len_byte & 0x80 == 0 {
        (usize::from(len_byte), 2usize)
    } else {
        let count = usize::from(len_byte & 0x7f);
        if count == 0 || count > 4 {
            return None;
        }
        let mut acc = 0usize;
        for idx in 0..count {
            let b = *data.get(offset.checked_add(2)?.checked_add(idx)?)?;
            acc = acc.checked_shl(8)?.checked_add(usize::from(b))?;
        }
        (acc, 2usize.checked_add(count)?)
    };

    let value_start = offset.checked_add(header_len)?;
    let end = value_start.checked_add(len)?;
    let full = data.get(offset..end)?;
    let value = data.get(value_start..end)?;
    Some((Tlv { tag, full, value }, end))
}

fn parse_issuer_name(name_der: &[u8]) -> Option<String> {
    find_dn_attr(name_der, OID_CN).or_else(|| find_dn_attr(name_der, OID_ORG))
}

fn find_dn_attr(name_der: &[u8], target_oid: &[u8]) -> Option<String> {
    let mut rdn_cursor = 0usize;
    let mut depth = 0usize;
    while rdn_cursor < name_der.len() && depth < MAX_DER_DEPTH {
        depth += 1;
        let (rdn_set, next_rdn) = read_tlv(name_der, rdn_cursor)?;
        rdn_cursor = next_rdn;
        if rdn_set.tag != TAG_SET {
            continue;
        }
        let mut atv_cursor = 0usize;
        while atv_cursor < rdn_set.value.len() {
            let (atv_seq, next_atv) = read_tlv(rdn_set.value, atv_cursor)?;
            atv_cursor = next_atv;
            if atv_seq.tag != TAG_SEQUENCE {
                continue;
            }
            let (oid_tlv, after_oid) = read_tlv(atv_seq.value, 0)?;
            if oid_tlv.tag != TAG_OID || oid_tlv.value != target_oid {
                continue;
            }
            let (val_tlv, _) = read_tlv(atv_seq.value, after_oid)?;
            if let Some(text) = decode_asn1_string(val_tlv) {
                return Some(text);
            }
        }
    }
    None
}

fn parse_validity(validity_der: &[u8]) -> (Option<String>, Option<String>) {
    let Some((nb_tlv, after_nb)) = read_tlv(validity_der, 0) else {
        return (None, None);
    };
    let not_before = decode_asn1_time(nb_tlv);
    let not_after = read_tlv(validity_der, after_nb).and_then(|(na, _)| decode_asn1_time(na));
    (not_before, not_after)
}

fn parse_san_extension(ext_wrapper_der: &[u8]) -> Vec<String> {
    let mut out = Vec::new();
    let Some((exts_seq, _)) = read_tlv(ext_wrapper_der, 0) else {
        return out;
    };
    if exts_seq.tag != TAG_SEQUENCE {
        return out;
    }

    let mut cursor = 0usize;
    while cursor < exts_seq.value.len() {
        let Some((ext_tlv, next)) = read_tlv(exts_seq.value, cursor) else {
            break;
        };
        cursor = next;
        if ext_tlv.tag != TAG_SEQUENCE {
            continue;
        }
        let Some((oid_tlv, mut pos)) = read_tlv(ext_tlv.value, 0) else {
            continue;
        };
        if oid_tlv.tag != TAG_OID || oid_tlv.value != OID_SAN {
            continue;
        }
        let Some((mut field_tlv, next_pos)) = read_tlv(ext_tlv.value, pos) else {
            continue;
        };
        // Skip optional `critical BOOLEAN` (0x01).
        if field_tlv.tag == 0x01 {
            pos = next_pos;
            let Some((octet, _)) = read_tlv(ext_tlv.value, pos) else {
                continue;
            };
            field_tlv = octet;
        }
        if field_tlv.tag != TAG_OCTET_STRING {
            continue;
        }
        collect_san_names(field_tlv.value, &mut out);
        break;
    }

    out
}

fn collect_san_names(san_octet_value: &[u8], out: &mut Vec<String>) {
    let Some((names_seq, _)) = read_tlv(san_octet_value, 0) else {
        return;
    };
    if names_seq.tag != TAG_SEQUENCE {
        return;
    }
    let mut cursor = 0usize;
    while cursor < names_seq.value.len() {
        let Some((entry, next)) = read_tlv(names_seq.value, cursor) else {
            break;
        };
        cursor = next;
        match entry.tag {
            TAG_SAN_DNS => {
                if let Ok(dns) = std::str::from_utf8(entry.value) {
                    out.push(dns.to_owned());
                }
            }
            TAG_SAN_IP => {
                if let Ok(octets) = <[u8; 4]>::try_from(entry.value) {
                    out.push(Ipv4Addr::from(octets).to_string());
                } else if let Ok(octets) = <[u8; 16]>::try_from(entry.value) {
                    out.push(Ipv6Addr::from(octets).to_string());
                }
            }
            _ => {}
        }
    }
}

fn decode_asn1_string(tlv: Tlv<'_>) -> Option<String> {
    if !matches!(
        tlv.tag,
        TAG_UTF8_STRING | TAG_PRINTABLE_STRING | TAG_IA5_STRING
    ) {
        return None;
    }
    std::str::from_utf8(tlv.value).ok().map(str::to_owned)
}

fn decode_asn1_time(tlv: Tlv<'_>) -> Option<String> {
    if !matches!(tlv.tag, TAG_UTC_TIME | TAG_GENERALIZED_TIME) {
        return None;
    }
    std::str::from_utf8(tlv.value).ok().map(str::to_owned)
}

fn format_protocol_version(version: ProtocolVersion) -> String {
    match version {
        ProtocolVersion::TLSv1_2 => "TLSv1.2".to_owned(),
        ProtocolVersion::TLSv1_3 => "TLSv1.3".to_owned(),
        other => format!("{other:?}"),
    }
}

fn sha256_lower_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn der_tlv(tag: u8, value: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(value.len() + 5);
        out.push(tag);
        let len = value.len();
        if len < 0x80 {
            out.push(len as u8);
        } else if len <= 0xff {
            out.push(0x81);
            out.push(len as u8);
        } else {
            out.push(0x82);
            out.push((len >> 8) as u8);
            out.push((len & 0xff) as u8);
        }
        out.extend_from_slice(value);
        out
    }

    fn der_name(oid: &[u8], value: &str) -> Vec<u8> {
        let oid_tlv = der_tlv(TAG_OID, oid);
        let str_tlv = der_tlv(TAG_UTF8_STRING, value.as_bytes());
        let atv = der_tlv(TAG_SEQUENCE, &[oid_tlv, str_tlv].concat());
        let rdn = der_tlv(TAG_SET, &atv);
        der_tlv(TAG_SEQUENCE, &rdn)
    }

    fn build_fixture_cert() -> (Vec<u8>, Vec<u8>) {
        let version = der_tlv(TAG_CTX_VERSION, &der_tlv(TAG_INTEGER, &[0x02]));
        let serial = der_tlv(TAG_INTEGER, &[0x01, 0x02]);
        let sig_alg = der_tlv(TAG_SEQUENCE, &der_tlv(TAG_OID, &[0x2a, 0x86, 0x48]));
        let issuer = der_name(OID_ORG, "Example CA");
        let validity = der_tlv(
            TAG_SEQUENCE,
            &[
                der_tlv(TAG_UTC_TIME, b"260101000000Z"),
                der_tlv(TAG_GENERALIZED_TIME, b"20300101000000Z"),
            ]
            .concat(),
        );
        let subject = der_name(OID_CN, "app.example.test");
        let spki = der_tlv(TAG_SEQUENCE, b"spki-test-payload");

        let san_values = [
            der_tlv(TAG_SAN_DNS, b"app.example.test"),
            der_tlv(TAG_SAN_DNS, b"*.example.test"),
            der_tlv(TAG_SAN_IP, &[127, 0, 0, 1]),
        ]
        .concat();
        let san_seq = der_tlv(TAG_SEQUENCE, &san_values);
        let san_ext = der_tlv(
            TAG_SEQUENCE,
            &[
                der_tlv(TAG_OID, OID_SAN),
                der_tlv(TAG_OCTET_STRING, &san_seq),
            ]
            .concat(),
        );
        let extensions = der_tlv(TAG_CTX_EXTENSIONS, &der_tlv(TAG_SEQUENCE, &san_ext));

        let tbs = der_tlv(
            TAG_SEQUENCE,
            &[
                version,
                serial,
                sig_alg.clone(),
                issuer,
                validity,
                subject,
                spki.clone(),
                extensions,
            ]
            .concat(),
        );
        let cert = der_tlv(
            TAG_SEQUENCE,
            &[tbs, sig_alg, der_tlv(0x03, &[0x00, 0xaa])].concat(),
        );
        (cert, spki)
    }

    #[test]
    fn parses_valid_x509_der_fixture() {
        let (cert, spki) = build_fixture_cert();
        let summary = parse_x509_der(
            &cert,
            "TLSv1_3".to_owned(),
            "TLS13_AES_256_GCM_SHA384".to_owned(),
        );
        let Some(summary) = summary else {
            panic!("expected valid cert summary");
        };
        assert_eq!(summary.subject_cn.as_deref(), Some("app.example.test"));
        assert_eq!(summary.issuer.as_deref(), Some("Example CA"));
        assert_eq!(summary.not_before.as_deref(), Some("260101000000Z"));
        assert_eq!(summary.not_after.as_deref(), Some("20300101000000Z"));
        assert_eq!(
            summary.sans,
            vec!["app.example.test", "*.example.test", "127.0.0.1"]
        );
        assert_eq!(summary.spki_sha256, sha256_lower_hex(&spki));
        assert_eq!(summary.protocol, "TLSv1_3");
        assert_eq!(summary.cipher_suite, "TLS13_AES_256_GCM_SHA384");
    }

    #[test]
    fn rejects_malformed_or_truncated_der_gracefully() {
        for bad in [&[][..], &[0x30], &[0x30, 0x85, 1, 2], &[0x02, 0x01, 0x01]] {
            assert!(parse_x509_der(bad, "TLSv1_3".to_owned(), "suite".to_owned()).is_none());
        }
    }
}
