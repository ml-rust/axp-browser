//! SSRF- and filter-checked WebSocket connection broker with per-origin limits.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;

use axp_browser_proto::ShieldMode;
use url::{Host, Url};

use crate::cookies::schemeful_site;
use crate::error::NetError;
use crate::filter::{FilterDecision, FilterEngine, FilterRequest, FilterResourceType};
use crate::ssrf::{IpFilterPolicy, resolve_and_filter_host};

/// Opaque identifier for an active broker-authorized WebSocket connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct WsConnectionId(pub u64);

/// Authorization ticket returned after passing filter, limit, and SSRF checks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WsConnectionTicket {
    /// Unique connection identifier used to release the slot via [`WebSocketBroker::release`].
    pub id: WsConnectionId,
    /// Profile owning the connection.
    pub profile_id: String,
    /// Normalized target origin (`ws://host:port` or `wss://host:port`).
    pub origin: String,
    /// Original target WebSocket URL.
    pub url: String,
    /// SSRF-checked socket addresses ready to dial directly.
    pub addrs: Vec<SocketAddr>,
    /// `true` when the URL scheme is `wss://`.
    pub is_tls: bool,
}

/// Broker enforcing per-`(profile_id, origin)` limits, content filters, and SSRF policy.
#[derive(Debug, Clone)]
pub struct WebSocketBroker {
    ip_policy: IpFilterPolicy,
    max_conns_per_origin: usize,
    shield_mode: ShieldMode,
    filter_engine: Option<Arc<FilterEngine>>,
    next_id: u64,
    active_by_id: HashMap<WsConnectionId, (String, String)>,
    counts_by_origin: HashMap<(String, String), usize>,
}

impl WebSocketBroker {
    /// Create a new broker with the given SSRF policy and per-`(profile_id, origin)` cap.
    #[must_use]
    pub fn new(ip_policy: IpFilterPolicy, max_conns_per_origin: usize) -> Self {
        Self {
            ip_policy,
            max_conns_per_origin,
            shield_mode: ShieldMode::Standard,
            filter_engine: None,
            next_id: 1,
            active_by_id: HashMap::new(),
            counts_by_origin: HashMap::new(),
        }
    }

    /// Attach an optional pre-dial [`FilterEngine`].
    #[must_use]
    pub fn with_filter_engine(mut self, engine: Arc<FilterEngine>) -> Self {
        self.filter_engine = Some(engine);
        self
    }

    /// Set the [`ShieldMode`] passed to the attached [`FilterEngine`].
    #[must_use]
    pub const fn with_shield_mode(mut self, mode: ShieldMode) -> Self {
        self.shield_mode = mode;
        self
    }

    /// Validate `url`, run optional filter checks, enforce origin limits, and resolve DNS safely.
    pub async fn authorize_connect(
        &mut self,
        profile_id: &str,
        top_site: Option<&str>,
        raw_url: &str,
    ) -> Result<WsConnectionTicket, NetError> {
        let (url, is_tls, host, port, origin) = parse_ws_target(raw_url)?;

        if let Some(engine) = self.filter_engine.as_deref()
            && !engine.is_empty()
        {
            let is_third_party = is_third_party_ws(&url, top_site);
            let req = FilterRequest {
                url: &url,
                top_site,
                initiator_origin: top_site,
                resource_type: FilterResourceType::Other,
                is_third_party,
            };
            if let FilterDecision::Block { rule } = engine.check(&req, self.shield_mode) {
                return Err(NetError::BlockedByFilter {
                    url: url.to_string(),
                    rule,
                });
            }
        }

        let key = (profile_id.to_owned(), origin.clone());
        let active = self.counts_by_origin.get(&key).copied().unwrap_or(0);
        if active >= self.max_conns_per_origin {
            return Err(NetError::Http(format!(
                "WebSocket connection limit exceeded ({}) for origin `{origin}`",
                self.max_conns_per_origin
            )));
        }

        let addrs = resolve_and_filter_host(&host, port, self.ip_policy).await?;
        let id = WsConnectionId(self.next_id);
        self.next_id = self.next_id.saturating_add(1);
        self.active_by_id.insert(id, key.clone());
        *self.counts_by_origin.entry(key).or_insert(0) += 1;

        Ok(WsConnectionTicket {
            id,
            profile_id: profile_id.to_owned(),
            origin,
            url: raw_url.to_owned(),
            addrs,
            is_tls,
        })
    }

    /// Release an active connection slot tracked by `id`.
    pub fn release(&mut self, id: WsConnectionId) -> bool {
        let Some(key) = self.active_by_id.remove(&id) else {
            return false;
        };
        if let Some(count) = self.counts_by_origin.get_mut(&key) {
            if *count <= 1 {
                self.counts_by_origin.remove(&key);
            } else {
                *count -= 1;
            }
        }
        true
    }

    /// Return active connection count for `(profile_id, origin)`.
    #[must_use]
    pub fn active_count(&self, profile_id: &str, origin: &str) -> usize {
        self.counts_by_origin
            .get(&(profile_id.to_owned(), origin.to_owned()))
            .copied()
            .unwrap_or(0)
    }

    /// Return total active connections across all profiles and origins.
    #[must_use]
    pub fn total_active(&self) -> usize {
        self.active_by_id.len()
    }
}

fn parse_ws_target(raw_url: &str) -> Result<(Url, bool, String, u16, String), NetError> {
    let url = Url::parse(raw_url).map_err(|err| NetError::InvalidUrl {
        url: raw_url.to_owned(),
        reason: err.to_string(),
    })?;
    let (is_tls, default_port) = match url.scheme() {
        "ws" => (false, 80),
        "wss" => (true, 443),
        other => {
            return Err(NetError::InvalidUrl {
                url: raw_url.to_owned(),
                reason: format!("unsupported WebSocket scheme `{other}`"),
            });
        }
    };
    let port = url.port().unwrap_or(default_port);
    let (host, origin_host) = match url.host() {
        Some(Host::Domain(d)) => {
            let lower = d.to_ascii_lowercase();
            (lower.clone(), lower)
        }
        Some(Host::Ipv4(v4)) => {
            let s = v4.to_string();
            (s.clone(), s)
        }
        Some(Host::Ipv6(v6)) => (v6.to_string(), format!("[{v6}]")),
        None => {
            return Err(NetError::InvalidUrl {
                url: raw_url.to_owned(),
                reason: "missing host".to_owned(),
            });
        }
    };
    let origin = format!("{}://{origin_host}:{port}", url.scheme());
    Ok((url, is_tls, host, port, origin))
}

fn is_third_party_ws(url: &Url, top_site: Option<&str>) -> bool {
    let Some(site_raw) = top_site else {
        return false;
    };
    let http_equiv = if url.scheme() == "wss" {
        url.as_str().replacen("wss://", "https://", 1)
    } else {
        url.as_str().replacen("ws://", "http://", 1)
    };
    let site_norm = if Url::parse(site_raw).is_ok() {
        schemeful_site(site_raw)
    } else {
        let host = site_raw.trim().trim_end_matches('.').to_ascii_lowercase();
        schemeful_site(&format!("https://{host}"))
    };
    let target_site = schemeful_site(&http_equiv);
    !site_norm.is_empty() && target_site != site_norm
}
