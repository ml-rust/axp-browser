//! Pinned single-resolution SSRF IP filter.
//!
//! Resolves DNS once, checks every returned address against the deny list, and returns
//! the canonicalized `SocketAddr` list so callers dial checked addresses directly.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

use crate::error::NetError;

/// Policy governing whether loopback addresses are permitted by [`check_ip_allowed`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IpFilterPolicy {
    /// Reject every private, loopback, link-local, special-use, and multicast address.
    PublicOnly,
    /// Permit `127.0.0.0/8` and `::1` while still rejecting every other reserved range.
    AllowLoopback,
}

/// Normalize `ip` via [`IpAddr::to_canonical`] and check it against the SSRF deny list.
pub fn check_ip_allowed(ip: IpAddr, policy: IpFilterPolicy) -> Result<IpAddr, NetError> {
    let canonical = ip.to_canonical();
    match canonical {
        IpAddr::V4(v4) => check_ipv4_allowed(v4, policy)?,
        IpAddr::V6(v6) => check_ipv6_allowed(v6, policy)?,
    }
    Ok(canonical)
}

/// Resolve `host:port` once, check every returned IP, and fail closed if any IP is denied
/// or resolution yields zero addresses.
pub async fn resolve_and_filter_host(
    host: &str,
    port: u16,
    policy: IpFilterPolicy,
) -> Result<Vec<SocketAddr>, NetError> {
    let trimmed = host.trim();
    if trimmed.is_empty() {
        return Err(NetError::DnsResolution {
            host: host.to_owned(),
            message: "host is empty".to_owned(),
        });
    }
    let normalized = trimmed
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(trimmed);

    let addrs = tokio::net::lookup_host((normalized, port))
        .await
        .map_err(|err| NetError::DnsResolution {
            host: host.to_owned(),
            message: err.to_string(),
        })?;

    let mut checked = Vec::new();
    for addr in addrs {
        let canonical_ip = check_ip_allowed(addr.ip(), policy)?;
        checked.push(SocketAddr::new(canonical_ip, addr.port()));
    }

    if checked.is_empty() {
        return Err(NetError::DnsResolution {
            host: host.to_owned(),
            message: "DNS lookup returned no addresses".to_owned(),
        });
    }
    Ok(checked)
}

fn check_ipv4_allowed(ip: Ipv4Addr, policy: IpFilterPolicy) -> Result<(), NetError> {
    if let Some(reason) = denied_ipv4_reason(ip, policy) {
        return Err(NetError::SsrfBlocked {
            addr: ip.to_string(),
            reason: reason.to_owned(),
        });
    }
    Ok(())
}

fn denied_ipv4_reason(ip: Ipv4Addr, policy: IpFilterPolicy) -> Option<&'static str> {
    let [a, b, ..] = ip.octets();
    if a == 0 {
        return Some("unspecified network (0.0.0.0/8)");
    }
    if a == 10 {
        return Some("private network (10.0.0.0/8)");
    }
    if a == 100 && (b & 0xc0) == 64 {
        return Some("shared address space (100.64.0.0/10)");
    }
    if a == 127 {
        return match policy {
            IpFilterPolicy::PublicOnly => Some("loopback (127.0.0.0/8)"),
            IpFilterPolicy::AllowLoopback => None,
        };
    }
    if a == 169 && b == 254 {
        return Some("link-local (169.254.0.0/16)");
    }
    if a == 172 && (b & 0xf0) == 16 {
        return Some("private network (172.16.0.0/12)");
    }
    if a == 192 && b == 168 {
        return Some("private network (192.168.0.0/16)");
    }
    if (a & 0xf0) == 224 {
        return Some("multicast (224.0.0.0/4)");
    }
    if (a & 0xf0) == 240 {
        return Some("reserved (240.0.0.0/4)");
    }
    None
}

fn check_ipv6_allowed(ip: Ipv6Addr, policy: IpFilterPolicy) -> Result<(), NetError> {
    if let Some(reason) = denied_ipv6_reason(ip, policy) {
        return Err(NetError::SsrfBlocked {
            addr: ip.to_string(),
            reason: reason.to_owned(),
        });
    }
    Ok(())
}

fn denied_ipv6_reason(ip: Ipv6Addr, policy: IpFilterPolicy) -> Option<&'static str> {
    if ip.is_unspecified() {
        return Some("unspecified (::)");
    }
    if ip.is_loopback() {
        return match policy {
            IpFilterPolicy::PublicOnly => Some("loopback (::1)"),
            IpFilterPolicy::AllowLoopback => None,
        };
    }
    let s = ip.segments();
    if s[0] == 0 && s[1] == 0 && s[2] == 0 && s[3] == 0 && s[4] == 0 && s[5] == 0xffff {
        return Some("IPv4-mapped IPv6 (::ffff:0:0/96)");
    }
    if s[0] == 0x0064 && s[1] == 0xff9b && s[2] == 0 && s[3] == 0 && s[4] == 0 && s[5] == 0 {
        return Some("NAT64 well-known prefix (64:ff9b::/96)");
    }
    if s[0] == 0x2002 {
        return Some("6to4 prefix (2002::/16)");
    }
    if (s[0] & 0xfe00) == 0xfc00 {
        return Some("unique local address (fc00::/7)");
    }
    if (s[0] & 0xffc0) == 0xfe80 {
        return Some("link-local (fe80::/10)");
    }
    if (s[0] & 0xff00) == 0xff00 {
        return Some("multicast (ff00::/8)");
    }
    None
}
