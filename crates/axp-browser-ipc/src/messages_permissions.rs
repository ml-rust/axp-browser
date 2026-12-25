//! Permission, geolocation, and subresource wire types shared between
//! `axp-browser-host` and sandboxed renderers.

/// Kind of subresource discovered during document parsing.
// SAFETY: `rkyv` derives emit internal unsafe code for archived byte layout;
// all untrusted buffers are checked with `bytecheck` via `rkyv::access`.
#[allow(unsafe_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub enum WireSubresourceKind {
    /// Image subresource referenced by the document.
    Image,
    /// Stylesheet subresource referenced by the document.
    Stylesheet,
    /// Script subresource referenced by the document.
    Script,
    /// Programmatic JavaScript `fetch()` network request.
    Fetch,
    /// Same-origin HTML document subresource referenced by an `<iframe>`.
    Document,
    /// Webfont subresource referenced by CSS `@font-face` or JS `FontFace`.
    Font,
}

/// Fetch and XMLHttpRequest credentials mode governing cookie attachment and CORS checks.
// SAFETY: `rkyv` derives emit internal unsafe code for archived byte layout;
// all untrusted buffers are checked with `bytecheck` via `rkyv::access`.
#[allow(unsafe_code)]
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Default, rkyv::Archive, rkyv::Serialize, rkyv::Deserialize,
)]
pub enum WireCredentialsMode {
    /// Omit cookies on both same-origin and cross-origin requests.
    Omit,
    /// Attach cookies only on same-origin requests (default).
    #[default]
    SameOrigin,
    /// Attach cookies on same-origin and cross-origin requests.
    Include,
}

impl WireCredentialsMode {
    /// Return the lowercase string representation (`"omit"`, `"same-origin"`, or `"include"`).
    #[must_use]
    pub const fn as_header_str(self) -> &'static str {
        match self {
            Self::Omit => "omit",
            Self::SameOrigin => "same-origin",
            Self::Include => "include",
        }
    }

    /// Parse a credentials mode string (`"omit"` or `"include"`), defaulting to `SameOrigin`.
    #[must_use]
    pub fn from_header_str(raw: &str) -> Self {
        let trimmed = raw.trim();
        if trimmed.eq_ignore_ascii_case("omit") {
            Self::Omit
        } else if trimmed.eq_ignore_ascii_case("include") {
            Self::Include
        } else {
            Self::SameOrigin
        }
    }
}

/// Site permission category mirrored over renderer IPC.
// SAFETY: `rkyv` derives emit internal unsafe code for archived byte layout;
// all untrusted buffers are checked with `bytecheck` via `rkyv::access`.
#[allow(unsafe_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub enum WirePermissionKind {
    /// Camera capture permission.
    Camera,
    /// Microphone capture permission.
    Microphone,
    /// Desktop notifications permission.
    Notifications,
    /// JavaScript execution permission.
    JavaScript,
    /// Clipboard read permission.
    ClipboardRead,
    /// Clipboard write permission.
    ClipboardWrite,
    /// Geolocation API permission.
    Geolocation,
    /// Media autoplay permission.
    Autoplay,
    /// WebAuthn passkey/security-key permission.
    WebAuthn,
    /// Local network access permission.
    LocalNetwork,
}

/// Site permission decision mirrored over renderer IPC.
// SAFETY: `rkyv` derives emit internal unsafe code for archived byte layout;
// all untrusted buffers are checked with `bytecheck` via `rkyv::access`.
#[allow(unsafe_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub enum WirePermissionDecision {
    /// Prompt the user before allowing access.
    Prompt,
    /// Allow access for the origin.
    Allow,
    /// Deny access for the origin.
    Deny,
}

/// Result returned by the host for a renderer `GeolocationRequest`.
// SAFETY: `rkyv` derives emit internal unsafe code for archived byte layout;
// all untrusted buffers are checked with `bytecheck` via `rkyv::access`.
#[allow(unsafe_code)]
#[derive(Debug, Clone, PartialEq, rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub enum WireGeolocationResult {
    /// Resolved geographic position.
    Position {
        /// Latitude in decimal degrees.
        latitude: f64,
        /// Longitude in decimal degrees.
        longitude: f64,
        /// Estimated accuracy radius in meters.
        accuracy_m: f64,
        /// Unix timestamp in milliseconds when the fix was acquired.
        timestamp_ms: u64,
    },
    /// Geolocation error matching W3C error codes.
    Error {
        /// Numeric error code (e.g., 1 = denied, 2 = unavailable, 3 = timeout).
        code: u8,
        /// Human-readable error message.
        message: String,
    },
}

/// Compute a lowercase 16-hex-character 64-bit FNV-1a digest of `bytes`.
///
/// Returns an empty string when `bytes` is empty.
#[must_use]
pub fn fnv1a_64_hex(bytes: &[u8]) -> String {
    if bytes.is_empty() {
        return String::new();
    }
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &byte in bytes {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{hash:016x}")
}
