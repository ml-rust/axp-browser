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
    let [a, b, c, _] = ip.octets();
    match (a, b, c) {
        (0, _, _) => Some("unspecified network (0.0.0.0/8)"),
        (10, _, _) => Some("private network (10.0.0.0/8)"),
        (100, 64..=127, _) => Some("shared address space (100.64.0.0/10)"),
        (127, _, _) => match policy {
            IpFilterPolicy::PublicOnly => Some("loopback (127.0.0.0/8)"),
            IpFilterPolicy::AllowLoopback => None,
        },
        (169, 254, _) => Some("link-local (169.254.0.0/16)"),
        (172, 16..=31, _) => Some("private network (172.16.0.0/12)"),
        (192, 0, 0) => Some("IETF protocol assignments (192.0.0.0/24)"),
        (192, 0, 2) => Some("documentation TEST-NET-1 (192.0.2.0/24)"),
        (192, 168, _) => Some("private network (192.168.0.0/16)"),
        (198, 18..=19, _) => Some("benchmarking (198.18.0.0/15)"),
        (198, 51, 100) => Some("documentation TEST-NET-2 (198.51.100.0/24)"),
        (203, 0, 113) => Some("documentation TEST-NET-3 (203.0.113.0/24)"),
        (224..=239, _, _) => Some("multicast (224.0.0.0/4)"),
        (240..=255, _, _) => Some("reserved (240.0.0.0/4)"),
        _ => None,
    }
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
    denied_ipv6_prefix(ip.segments())
}

fn denied_ipv6_prefix(s: [u16; 8]) -> Option<&'static str> {
    match s {
        [0, 0, 0, 0, 0, 0xffff, _, _] => Some("IPv4-mapped IPv6 (::ffff:0:0/96)"),
        [0x0064, 0xff9b, 0, 0, 0, 0, _, _] => Some("NAT64 well-known prefix (64:ff9b::/96)"),
        [0x0100, 0, 0, 0, _, _, _, _] => Some("discard-only prefix (100::/64)"),
        [0x2001, 0x0000, _, _, _, _, _, _] => Some("Teredo tunneling prefix (2001::/32)"),
        [0x2001, 0x0db8, _, _, _, _, _, _] => Some("documentation prefix (2001:db8::/32)"),
        [0x2002, _, _, _, _, _, _, _] => Some("6to4 prefix (2002::/16)"),
        [0xfc00..=0xfdff, _, _, _, _, _, _, _] => Some("unique local address (fc00::/7)"),
        [0xfe80..=0xfebf, _, _, _, _, _, _, _] => Some("link-local (fe80::/10)"),
        [0xff00..=0xffff, _, _, _, _, _, _, _] => Some("multicast (ff00::/8)"),
        _ => None,
    }
}
