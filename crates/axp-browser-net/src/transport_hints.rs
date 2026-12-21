//! `103 Early Hints` `Link` parsing, IDNA Punycode normalization,
//! `COEP: credentialless` policy, and Private Network Access (PNA) checks.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use url::{Host, Url};

use crate::error::NetError;

/// Relation token parsed from an HTTP `Link` header in a `103 Early Hints` response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EarlyHintRel {
    /// `rel=preload` resource hint.
    Preload,
    /// `rel=preconnect` origin hint.
    Preconnect,
    /// `rel=modulepreload` ES module hint.
    ModulePreload,
    /// Any other relation token.
    Other(String),
}

/// Structured link entry parsed from a `103 Early Hints` `Link` header.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EarlyHintLink {
    /// Target URI reference enclosed in `<...>`.
    pub href: String,
    /// Link relation (`preload`, `preconnect`, `modulepreload`, or other).
    pub rel: EarlyHintRel,
    /// Optional `as` destination attribute (for example `script`, `style`, `image`).
    pub as_type: Option<String>,
    /// Optional `crossorigin` attribute value (`""` when valueless).
    pub crossorigin: Option<String>,
}

/// Parse all `Link` headers into typed [`EarlyHintLink`] entries.
#[must_use]
pub fn parse_early_hints_links(headers: &[(String, String)]) -> Vec<EarlyHintLink> {
    let mut out = Vec::new();
    for (name, value) in headers {
        if !name.eq_ignore_ascii_case("link") {
            continue;
        }
        for raw_entry in split_link_entries(value) {
            if let Some(link) = parse_single_link(raw_entry) {
                out.push(link);
            }
        }
    }
    out
}

fn split_link_entries(input: &str) -> Vec<&str> {
    let mut entries = Vec::new();
    let mut start = 0usize;
    let mut in_angle = false;
    let mut in_quotes = false;
    let mut escaped = false;

    for (idx, ch) in input.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match ch {
            '\\' if in_quotes => escaped = true,
            '"' if !in_angle => in_quotes = !in_quotes,
            '<' if !in_quotes => in_angle = true,
            '>' if !in_quotes => in_angle = false,
            ',' if !in_angle && !in_quotes => {
                entries.push(&input[start..idx]);
                start = idx + 1;
            }
            _ => {}
        }
    }
    entries.push(&input[start..]);
    entries
}

fn split_link_params(input: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut start = 0usize;
    let mut in_quotes = false;
    let mut escaped = false;

    for (idx, ch) in input.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match ch {
            '\\' if in_quotes => escaped = true,
            '"' => in_quotes = !in_quotes,
            ';' if !in_quotes => {
                parts.push(&input[start..idx]);
                start = idx + 1;
            }
            _ => {}
        }
    }
    parts.push(&input[start..]);
    parts
}

fn parse_single_link(raw: &str) -> Option<EarlyHintLink> {
    let trimmed = raw.trim();
    let after_open = trimmed.strip_prefix('<')?;
    let (href_raw, params_raw) = after_open.split_once('>')?;
    let href = href_raw.trim();
    if href.is_empty() {
        return None;
    }

    let mut rel = None;
    let mut as_type = None;
    let mut crossorigin = None;

    for part in split_link_params(params_raw).into_iter().skip(1) {
        let param = part.trim();
        if param.is_empty() {
            continue;
        }
        let (key, val) = match param.split_once('=') {
            Some((k, v)) => (k.trim(), Some(unquote(v.trim()))),
            None => (param, None),
        };
        if key.eq_ignore_ascii_case("rel") {
            if rel.is_none()
                && let Some(r) = val
            {
                rel = Some(parse_rel(r));
            }
        } else if key.eq_ignore_ascii_case("as") {
            if let Some(a) = val {
                as_type = Some(a.to_owned());
            }
        } else if key.eq_ignore_ascii_case("crossorigin") {
            crossorigin = Some(val.unwrap_or_default().to_owned());
        }
    }

    Some(EarlyHintLink {
        href: href.to_owned(),
        rel: rel?,
        as_type,
        crossorigin,
    })
}

fn parse_rel(raw: &str) -> EarlyHintRel {
    if raw.eq_ignore_ascii_case("preload") {
        EarlyHintRel::Preload
    } else if raw.eq_ignore_ascii_case("preconnect") {
        EarlyHintRel::Preconnect
    } else if raw.eq_ignore_ascii_case("modulepreload") {
        EarlyHintRel::ModulePreload
    } else {
        EarlyHintRel::Other(raw.to_ascii_lowercase())
    }
}

fn unquote(value: &str) -> &str {
    value
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .unwrap_or(value)
}

/// Normalize an origin hostname via WHATWG/UTS #46 IDNA Punycode.
///
/// Non-ASCII internationalized domains convert to lowercase ACE (`xn--...`).
/// IPv4 and IPv6 literals are returned in canonical form (IPv6 unbracketed).
pub fn normalize_origin_host(host: &str) -> Result<String, NetError> {
    let trimmed = host.trim();
    if trimmed.is_empty() {
        return Err(NetError::InvalidUrl {
            url: host.to_owned(),
            reason: "host is empty".to_owned(),
        });
    }
    if trimmed.contains('/')
        || trimmed.contains('?')
        || trimmed.contains('#')
        || trimmed.contains('@')
    {
        return Err(NetError::InvalidUrl {
            url: host.to_owned(),
            reason: "host contains forbidden URL delimiter".to_owned(),
        });
    }
    if trimmed.starts_with('[') {
        if !trimmed.ends_with(']') {
            return Err(NetError::InvalidUrl {
                url: host.to_owned(),
                reason: "bracketed IPv6 host must end with `]`".to_owned(),
            });
        }
    } else if trimmed.contains(':') || trimmed.contains('[') || trimmed.contains(']') {
        return Err(NetError::InvalidUrl {
            url: host.to_owned(),
            reason: "input must be a bare host without port or brackets".to_owned(),
        });
    }
    let synthetic = format!("https://{trimmed}");
    let parsed = Url::parse(&synthetic).map_err(|err| NetError::InvalidUrl {
        url: host.to_owned(),
        reason: err.to_string(),
    })?;
    if parsed.port().is_some() || parsed.path() != "/" || parsed.query().is_some() {
        return Err(NetError::InvalidUrl {
            url: host.to_owned(),
            reason: "input must be a bare host without port or path".to_owned(),
        });
    }
    match parsed.host() {
        Some(Host::Domain(domain)) => Ok(domain.to_ascii_lowercase()),
        Some(Host::Ipv4(v4)) => Ok(v4.to_string()),
        Some(Host::Ipv6(v6)) => Ok(v6.to_string()),
        None => Err(NetError::InvalidUrl {
            url: host.to_owned(),
            reason: "missing host after IDNA normalization".to_owned(),
        }),
    }
}

/// Parsed `Cross-Origin-Embedder-Policy` (COEP) header value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CoepPolicy {
    /// Default permissive policy (`unsafe-none`).
    #[default]
    UnsafeNone,
    /// Cross-origin resources must opt in via CORP or CORS (`require-corp`).
    RequireCorp,
    /// Cross-origin no-CORS requests omit credentials (`credentialless`).
    Credentialless,
}

impl CoepPolicy {
    /// Parse a single `Cross-Origin-Embedder-Policy` header value.
    #[must_use]
    pub fn from_header(value: &str) -> Self {
        let token = value
            .split(';')
            .next()
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();
        match token.as_str() {
            "require-corp" => Self::RequireCorp,
            "credentialless" => Self::Credentialless,
            _ => Self::UnsafeNone,
        }
    }

    /// Return `true` if this policy satisfies the COEP side of cross-origin isolation.
    #[must_use]
    pub const fn allows_cross_origin_isolation(self) -> bool {
        matches!(self, Self::RequireCorp | Self::Credentialless)
    }
}

/// Extract the effective [`CoepPolicy`] from HTTP response headers.
///
/// Multiple conflicting `Cross-Origin-Embedder-Policy` headers fall back to
/// [`CoepPolicy::UnsafeNone`].
#[must_use]
pub fn parse_coep_header(headers: &[(String, String)]) -> CoepPolicy {
    let mut effective: Option<CoepPolicy> = None;
    for (name, value) in headers {
        if !name.eq_ignore_ascii_case("cross-origin-embedder-policy") {
            continue;
        }
        let policy = CoepPolicy::from_header(value);
        match effective {
            None => effective = Some(policy),
            Some(existing) if existing != policy => return CoepPolicy::UnsafeNone,
            Some(_) => {}
        }
    }
    effective.unwrap_or(CoepPolicy::UnsafeNone)
}

/// Private Network Access (PNA) address space classification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IpAddressSpace {
    /// Globally routable public address space.
    Public,
    /// Private LAN, link-local, ULA, or carrier-grade NAT address space.
    Private,
    /// Loopback address space (`127.0.0.0/8`, `::1`).
    Local,
}

/// Classify `ip` into its PNA [`IpAddressSpace`] after canonicalizing IPv4-mapped IPv6.
#[must_use]
pub fn classify_address_space(ip: IpAddr) -> IpAddressSpace {
    match ip.to_canonical() {
        IpAddr::V4(v4) => classify_ipv4_space(v4),
        IpAddr::V6(v6) => classify_ipv6_space(v6),
    }
}

fn classify_ipv4_space(ip: Ipv4Addr) -> IpAddressSpace {
    let [a, b, _, _] = ip.octets();
    match (a, b) {
        (127, _) | (0, _) => IpAddressSpace::Local,
        (10, _) | (172, 16..=31) | (192, 168) | (169, 254) | (100, 64..=127) => {
            IpAddressSpace::Private
        }
        _ => IpAddressSpace::Public,
    }
}

fn classify_ipv6_space(ip: Ipv6Addr) -> IpAddressSpace {
    if ip.is_loopback() || ip.is_unspecified() {
        return IpAddressSpace::Local;
    }
    match ip.segments() {
        [0xfc00..=0xfdff, ..] | [0xfe80..=0xfebf, ..] => IpAddressSpace::Private,
        _ => IpAddressSpace::Public,
    }
}

/// Return `true` when transitioning from `initiator` to `target` requires a PNA preflight.
#[must_use]
pub const fn requires_pna_preflight(initiator: IpAddressSpace, target: IpAddressSpace) -> bool {
    matches!(
        (initiator, target),
        (
            IpAddressSpace::Public,
            IpAddressSpace::Private | IpAddressSpace::Local
        ) | (IpAddressSpace::Private, IpAddressSpace::Local)
    )
}

/// Validate a PNA transition against `Access-Control-Allow-Private-Network: true`.
#[must_use]
pub fn validate_pna_preflight(
    initiator: IpAddressSpace,
    target: IpAddressSpace,
    resp_headers: &[(String, String)],
) -> bool {
    if !requires_pna_preflight(initiator, target) {
        return true;
    }
    let mut found = false;
    for (name, value) in resp_headers {
        if name.eq_ignore_ascii_case("access-control-allow-private-network") {
            found = true;
            if value.trim() != "true" {
                return false;
            }
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_early_hints_link_headers() {
        let headers = vec![
            (
                "Link".to_owned(),
                "<https://cdn.example/app.js>; rel=preload; as=script; crossorigin, \
                 <https://api.example>; rel=\"preconnect\""
                    .to_owned(),
            ),
            (
                "link".to_owned(),
                "</mod.mjs>; rel=modulepreload; as=script".to_owned(),
            ),
            ("content-type".to_owned(), "text/html".to_owned()),
        ];

        let links = parse_early_hints_links(&headers);
        assert_eq!(links.len(), 3);
        assert_eq!(
            links[0],
            EarlyHintLink {
                href: "https://cdn.example/app.js".to_owned(),
                rel: EarlyHintRel::Preload,
                as_type: Some("script".to_owned()),
                crossorigin: Some(String::new()),
            }
        );
        assert_eq!(
            links[1],
            EarlyHintLink {
                href: "https://api.example".to_owned(),
                rel: EarlyHintRel::Preconnect,
                as_type: None,
                crossorigin: None,
            }
        );
        assert_eq!(links[2].rel, EarlyHintRel::ModulePreload);
    }

    #[test]
    fn normalizes_idna_punycode_and_rejects_bad_hosts() -> Result<(), NetError> {
        assert_eq!(normalize_origin_host("münchen.de")?, "xn--mnchen-3ya.de");
        assert_eq!(normalize_origin_host("EXAMPLE.COM")?, "example.com");
        assert_eq!(normalize_origin_host("127.0.0.1")?, "127.0.0.1");
        assert_eq!(normalize_origin_host("[::1]")?, "::1");
        assert!(normalize_origin_host("").is_err());
        assert!(normalize_origin_host("example.com/path").is_err());
        assert!(normalize_origin_host("user@example.com").is_err());
        assert!(normalize_origin_host("example.com:8080").is_err());
        Ok(())
    }

    #[test]
    fn parses_coep_credentialless_and_require_corp() {
        assert_eq!(
            CoepPolicy::from_header("credentialless; report-to=\"coop\""),
            CoepPolicy::Credentialless
        );
        assert!(CoepPolicy::Credentialless.allows_cross_origin_isolation());
        assert!(CoepPolicy::RequireCorp.allows_cross_origin_isolation());
        assert!(!CoepPolicy::UnsafeNone.allows_cross_origin_isolation());

        let hdrs = vec![(
            "Cross-Origin-Embedder-Policy".to_owned(),
            "credentialless".to_owned(),
        )];
        assert_eq!(parse_coep_header(&hdrs), CoepPolicy::Credentialless);
    }

    #[test]
    fn validates_pna_preflight_transitions() {
        let public_ip = IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34));
        let private_ip = IpAddr::V4(Ipv4Addr::new(192, 168, 1, 10));
        let local_ip = IpAddr::V4(Ipv4Addr::LOCALHOST);

        let public = classify_address_space(public_ip);
        let private = classify_address_space(private_ip);
        let local = classify_address_space(local_ip);
        assert_eq!(public, IpAddressSpace::Public);
        assert_eq!(private, IpAddressSpace::Private);
        assert_eq!(local, IpAddressSpace::Local);

        assert!(requires_pna_preflight(public, private));
        assert!(requires_pna_preflight(public, local));
        assert!(requires_pna_preflight(private, local));
        assert!(!requires_pna_preflight(local, public));
        assert!(!requires_pna_preflight(private, private));

        assert!(!validate_pna_preflight(public, local, &[]));
        let allow_hdrs = vec![(
            "Access-Control-Allow-Private-Network".to_owned(),
            "true".to_owned(),
        )];
        assert!(validate_pna_preflight(public, local, &allow_hdrs));
        assert!(validate_pna_preflight(local, public, &[]));

        let wrong_case = vec![(
            "Access-Control-Allow-Private-Network".to_owned(),
            "TRUE".to_owned(),
        )];
        assert!(!validate_pna_preflight(public, local, &wrong_case));

        let conflicting = vec![
            (
                "Access-Control-Allow-Private-Network".to_owned(),
                "true".to_owned(),
            ),
            (
                "access-control-allow-private-network".to_owned(),
                "false".to_owned(),
            ),
        ];
        assert!(!validate_pna_preflight(public, local, &conflicting));
    }

    #[test]
    fn guards_link_params_host_ports_and_conflicting_coep() {
        let headers = vec![(
            "Link".to_owned(),
            "<https://cdn.example/a.js>; title=\"a; rel=preconnect; b\\\"c\"; rel=preload; rel=preconnect; as=script"
                .to_owned(),
        )];
        let links = parse_early_hints_links(&headers);
        assert_eq!(links.len(), 1);
        assert_eq!(links[0].rel, EarlyHintRel::Preload);
        assert_eq!(links[0].as_type.as_deref(), Some("script"));

        assert!(normalize_origin_host("example.com:443").is_err());
        assert!(normalize_origin_host("example.com:").is_err());
        assert!(normalize_origin_host("[::1]:443").is_err());
        assert!(normalize_origin_host("[::1]extra").is_err());

        let same_coep = vec![
            (
                "Cross-Origin-Embedder-Policy".to_owned(),
                "credentialless".to_owned(),
            ),
            (
                "cross-origin-embedder-policy".to_owned(),
                "credentialless; report-to=\"x\"".to_owned(),
            ),
        ];
        assert_eq!(parse_coep_header(&same_coep), CoepPolicy::Credentialless);

        let conflicting_coep = vec![
            (
                "Cross-Origin-Embedder-Policy".to_owned(),
                "credentialless".to_owned(),
            ),
            (
                "cross-origin-embedder-policy".to_owned(),
                "require-corp".to_owned(),
            ),
        ];
        assert_eq!(parse_coep_header(&conflicting_coep), CoepPolicy::UnsafeNone);
    }
}
