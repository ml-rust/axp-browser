//! Error types for `axp-browser-net`.

use thiserror::Error;

/// Errors returned by network transfer policy and filename checks.
#[derive(Debug, Clone, Error, PartialEq, Eq)]
pub enum NetError {
    /// A `Content-Disposition` filename contained no safe path characters.
    #[error("transfer filename is empty after sanitization")]
    EmptyFilename,

    /// A transfer size exceeded its configured upload or download cap.
    #[error("transfer size {actual} bytes exceeds cap of {limit} bytes")]
    TransferTooLarge {
        /// Maximum permitted transfer bytes.
        limit: u64,
        /// Requested or observed transfer bytes.
        actual: u64,
    },

    /// An upload path or intermediate directory resolved to a symbolic link.
    #[error("symlink rejected for transfer path `{path}`")]
    SymlinkRejected {
        /// Offending path string.
        path: String,
    },

    /// A transfer path or identifier attempted directory traversal or used invalid segments.
    #[error("path traversal rejected for `{path}`")]
    PathTraversal {
        /// Offending path or transfer identifier.
        path: String,
    },

    /// Requested transfer identifier has no active staged download.
    #[error("unknown active transfer `{transfer_id}`")]
    TransferNotFound {
        /// Missing transfer identifier.
        transfer_id: String,
    },

    /// Filesystem I/O error encountered during transfer staging, publish, or upload checks.
    #[error("transfer io error: {message}")]
    Io {
        /// Diagnostic error message.
        message: String,
    },

    /// Invalid or unsupported URL supplied for a loopback fetch.
    #[error("invalid URL `{url}`: {reason}")]
    InvalidUrl {
        /// Original URL string.
        url: String,
        /// Reason the URL was rejected.
        reason: String,
    },

    /// Only loopback HTTP URLs are permitted by the loopback HTTP client.
    #[error("non-loopback host rejected: `{0}`")]
    NonLoopbackHost(String),

    /// Loopback HTTP request or connection error.
    #[error("HTTP error: {0}")]
    Http(String),

    /// HTTP response body exceeded the configured byte cap.
    #[error("HTTP response exceeded cap of {limit} bytes")]
    ResponseTooLarge {
        /// Maximum permitted response body bytes.
        limit: usize,
    },

    /// HTTP server returned a non-success status code.
    #[error("HTTP status {status} for `{url}`")]
    HttpStatus {
        /// Numeric HTTP status code.
        status: u16,
        /// Target URL string.
        url: String,
    },

    /// JSON serialization error for an HTTP request payload.
    #[error("JSON error: {0}")]
    Json(String),

    /// IP address or resolved DNS record was blocked by the SSRF filter.
    #[error("SSRF policy rejected `{addr}`: {reason}")]
    SsrfBlocked {
        /// Rejected IP address string.
        addr: String,
        /// Reason the address was rejected.
        reason: String,
    },

    /// Host DNS resolution failed or returned no usable addresses.
    #[error("DNS resolution failed for `{host}`: {message}")]
    DnsResolution {
        /// Target hostname.
        host: String,
        /// Diagnostic error message.
        message: String,
    },

    /// Cookie failed security, formatting, suffix, or capacity validation.
    #[error("invalid cookie: {reason}")]
    InvalidCookie {
        /// Reason the cookie was rejected.
        reason: String,
    },

    /// Partitioned storage quota would be exceeded by the write.
    #[error("storage quota exceeded for {scope}: {actual} bytes exceeds limit of {limit} bytes")]
    QuotaExceeded {
        /// Quota scope (`origin`, `top_site`, or `profile`).
        scope: String,
        /// Maximum permitted bytes for the scope.
        limit: u64,
        /// Projected bytes after the write.
        actual: u64,
    },

    /// Persistent partitioned storage backend error.
    #[error("storage error: {message}")]
    Storage {
        /// Diagnostic error message.
        message: String,
    },

    /// Published download destination already exists.
    #[error("download target already exists: `{path}`")]
    TargetExists {
        /// Colliding destination path.
        path: String,
    },

    /// Existing broker directory is owned by an unexpected user ID.
    #[error("directory `{path}` owned by uid {actual_uid}, expected uid {expected_uid}")]
    OwnershipMismatch {
        /// Directory path.
        path: String,
        /// Effective UID of the current process.
        expected_uid: u32,
        /// UID reported on the existing directory.
        actual_uid: u32,
    },

    /// Request URL matched a content-blocking filter rule before DNS or TCP dial.
    #[error("request to `{url}` blocked by filter rule `{rule}`")]
    BlockedByFilter {
        /// Target URL that was blocked.
        url: String,
        /// Filter rule that triggered the block.
        rule: String,
    },

    /// Strict TLS error for a host covered by HSTS preload or dynamic policy.
    #[error("HSTS TLS error for `{host}`: {message}")]
    HstsTlsError {
        /// Target hostname covered by HSTS.
        host: String,
        /// Underlying TLS error message.
        message: String,
    },

    /// Unsupported or corrupt HTTP `Content-Encoding` stream.
    #[error("content-encoding `{encoding}` error: {message}")]
    ContentEncodingError {
        /// Encoding token that failed to parse or decode.
        encoding: String,
        /// Underlying decode or syntax error message.
        message: String,
    },

    /// Malformed or unsatisfiable HTTP byte-range header.
    #[error("invalid HTTP range header `{header}`: {reason}")]
    InvalidRange {
        /// Raw `Range` or `Content-Range` header value.
        header: String,
        /// Reason the header was rejected.
        reason: String,
    },

    /// Malformed or non-canonical RFC 4648 base64 payload.
    #[error("invalid base64 payload: {reason}")]
    InvalidBase64 {
        /// Reason decoding failed.
        reason: String,
    },
}
