//! Shared network privacy, shield mode, cookie policy, and TLS metadata types.

use serde::{Deserialize, Serialize};

/// Content-blocking and tracking-protection aggressiveness level.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ShieldMode {
    /// Balanced tracking-parameter stripping and filter list enforcement (default).
    #[default]
    Standard,
    /// Aggressive tracking-parameter stripping and filter list enforcement.
    Strict,
    /// Disable filter blocking and tracking-parameter stripping for the request or site.
    Off,
}

/// Policy governing cross-site (third-party) cookie storage and attachment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ThirdPartyCookiePolicy {
    /// Reject and omit all cookies when the request origin differs from the top-level site.
    BlockAll,
    /// Permit third-party cookies only when both `Partitioned` and `Secure` are set (default).
    #[default]
    PartitionedOnly,
    /// Permit third-party cookies subject to standard `SameSite` and `Secure` rules.
    Allow,
}

/// Summary metadata extracted from the peer leaf TLS certificate and negotiated session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TlsCertSummary {
    /// Subject Common Name (OID `2.5.4.3`), if present.
    pub subject_cn: Option<String>,
    /// Subject Alternative Name entries (`dNSName` and `iPAddress`).
    pub sans: Vec<String>,
    /// Issuer Common Name (OID `2.5.4.3`) or Organization (OID `2.5.4.10`), if present.
    pub issuer: Option<String>,
    /// Certificate `notBefore` validity timestamp string, if decoded.
    pub not_before: Option<String>,
    /// Certificate `notAfter` validity timestamp string, if decoded.
    pub not_after: Option<String>,
    /// Lowercase hex SHA-256 digest of the raw `SubjectPublicKeyInfo` DER TLV bytes.
    pub spki_sha256: String,
    /// Negotiated TLS protocol version label (for example `TLSv1.3`).
    pub protocol: String,
    /// Negotiated TLS cipher suite label.
    pub cipher_suite: String,
}
