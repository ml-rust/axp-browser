//! Pure-Rust WHATWG `URLPattern` compiler and matcher.
//!
//! Supports string and [`UrlPatternInit`] construction with `base_url` inheritance,
//! literals, named groups (`:id`), custom regex groups (`:id(\d+)`), unnamed groups
//! (`(\d+)`), wildcards (`*`), modifiers (`?`, `+`, `*`), and escaped characters.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use thiserror::Error;
use url::Url;

use super::compiler::{ComponentPattern, compile_component};

const MAX_PATTERN_LEN: usize = 4_096;

/// Errors returned while parsing or compiling a [`UrlPattern`].
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum UrlPatternError {
    /// Pattern syntax was invalid.
    #[error("invalid URLPattern: {0}")]
    InvalidPattern(String),
    /// Base URL or input URL could not be parsed.
    #[error("invalid URL for URLPattern: {0}")]
    InvalidUrl(String),
    /// Regex group exceeded supported complexity or length bounds.
    #[error("URLPattern regex too complex: {0}")]
    RegexTooComplex(String),
}

/// Structured component initializer matching WHATWG `URLPatternInit`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UrlPatternInit {
    /// URL protocol without trailing colon (for example `"https"`).
    pub protocol: Option<String>,
    /// URL username component.
    pub username: Option<String>,
    /// URL password component.
    pub password: Option<String>,
    /// URL hostname component (for example `"*.example.com"`).
    pub hostname: Option<String>,
    /// URL port component.
    pub port: Option<String>,
    /// URL pathname component (for example `"/users/:id"`).
    pub pathname: Option<String>,
    /// URL query string without leading `?`.
    pub search: Option<String>,
    /// URL fragment without leading `#`.
    pub hash: Option<String>,
    /// Optional base URL used to inherit unspecified components.
    pub base_url: Option<String>,
}

/// Match result for a single URL component.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UrlPatternComponentResult {
    /// Normalized component string tested against the pattern.
    pub input: String,
    /// Captured named and positional groups.
    pub groups: HashMap<String, Option<String>>,
}

/// Match result returned by [`UrlPattern::exec`] and [`UrlPattern::exec_init`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UrlPatternResult {
    /// Protocol match result.
    pub protocol: UrlPatternComponentResult,
    /// Username match result.
    pub username: UrlPatternComponentResult,
    /// Password match result.
    pub password: UrlPatternComponentResult,
    /// Hostname match result.
    pub hostname: UrlPatternComponentResult,
    /// Port match result.
    pub port: UrlPatternComponentResult,
    /// Pathname match result.
    pub pathname: UrlPatternComponentResult,
    /// Search/query match result.
    pub search: UrlPatternComponentResult,
    /// Hash/fragment match result.
    pub hash: UrlPatternComponentResult,
}

/// Compiled WHATWG `URLPattern`.
#[derive(Debug, Clone)]
pub struct UrlPattern {
    protocol: ComponentPattern,
    username: ComponentPattern,
    password: ComponentPattern,
    hostname: ComponentPattern,
    port: ComponentPattern,
    pathname: ComponentPattern,
    search: ComponentPattern,
    hash: ComponentPattern,
}

impl UrlPattern {
    /// Compile a `URLPattern` from a pattern string and optional `base_url`.
    pub fn new(input: &str, base_url: Option<&str>) -> Result<Self, UrlPatternError> {
        let init = parse_pattern_string(input, base_url)?;
        Self::from_init(&init)
    }

    /// Compile a `URLPattern` from structured components.
    pub fn from_init(init: &UrlPatternInit) -> Result<Self, UrlPatternError> {
        let base = match init.base_url.as_deref() {
            Some(raw) => {
                Some(Url::parse(raw).map_err(|e| UrlPatternError::InvalidUrl(e.to_string()))?)
            }
            None => None,
        };
        let resolved = apply_base_url(init, base.as_ref());
        Ok(Self {
            protocol: compile_component(&resolved.protocol, None, false)?,
            username: compile_component(&resolved.username, None, false)?,
            password: compile_component(&resolved.password, None, false)?,
            hostname: compile_component(&resolved.hostname, Some('.'), true)?,
            port: compile_component(&resolved.port, None, false)?,
            pathname: compile_component(&resolved.pathname, Some('/'), false)?,
            search: compile_component(strip_prefix_opt(&resolved.search, '?'), None, false)?,
            hash: compile_component(strip_prefix_opt(&resolved.hash, '#'), None, false)?,
        })
    }

    /// Test whether `input` (resolved against optional `base_url`) matches this pattern.
    pub fn test(&self, input: &str, base_url: Option<&str>) -> bool {
        self.exec(input, base_url).is_some()
    }

    /// Test whether structured `init` components match this pattern.
    pub fn test_init(&self, init: &UrlPatternInit) -> bool {
        self.exec_init(init).is_some()
    }

    /// Match `input` (resolved against optional `base_url`) and return captured groups.
    pub fn exec(&self, input: &str, base_url: Option<&str>) -> Option<UrlPatternResult> {
        let url = resolve_input_url(input, base_url).ok()?;
        let port = url.port().map(|p| p.to_string()).unwrap_or_default();
        self.match_components(
            url.scheme(),
            url.username(),
            url.password().unwrap_or(""),
            url.host_str().unwrap_or(""),
            &port,
            url.path(),
            url.query().unwrap_or(""),
            url.fragment().unwrap_or(""),
        )
    }

    /// Match structured `init` components and return captured groups.
    pub fn exec_init(&self, init: &UrlPatternInit) -> Option<UrlPatternResult> {
        let base = match init.base_url.as_deref() {
            Some(raw) => Some(Url::parse(raw).ok()?),
            None => None,
        };
        let protocol = init
            .protocol
            .as_deref()
            .or_else(|| base.as_ref().map(Url::scheme))
            .unwrap_or("");
        let username = init
            .username
            .as_deref()
            .or_else(|| base.as_ref().map(Url::username))
            .unwrap_or("");
        let password = init
            .password
            .as_deref()
            .or_else(|| base.as_ref().and_then(Url::password))
            .unwrap_or("");
        let hostname = init
            .hostname
            .as_deref()
            .or_else(|| base.as_ref().and_then(Url::host_str))
            .unwrap_or("");
        let base_port = base.as_ref().and_then(Url::port).map(|p| p.to_string());
        let port = init.port.as_deref().or(base_port.as_deref()).unwrap_or("");
        let pathname = init
            .pathname
            .as_deref()
            .or_else(|| base.as_ref().map(Url::path))
            .unwrap_or("");
        let search = strip_prefix_opt(
            init.search
                .as_deref()
                .or_else(|| base.as_ref().and_then(Url::query))
                .unwrap_or(""),
            '?',
        );
        let hash = strip_prefix_opt(
            init.hash
                .as_deref()
                .or_else(|| base.as_ref().and_then(Url::fragment))
                .unwrap_or(""),
            '#',
        );
        self.match_components(
            protocol, username, password, hostname, port, pathname, search, hash,
        )
    }

    /// Compiled protocol pattern string.
    pub fn protocol(&self) -> &str {
        &self.protocol.raw
    }

    /// Compiled username pattern string.
    pub fn username(&self) -> &str {
        &self.username.raw
    }

    /// Compiled password pattern string.
    pub fn password(&self) -> &str {
        &self.password.raw
    }

    /// Compiled hostname pattern string.
    pub fn hostname(&self) -> &str {
        &self.hostname.raw
    }

    /// Compiled port pattern string.
    pub fn port(&self) -> &str {
        &self.port.raw
    }

    /// Compiled pathname pattern string.
    pub fn pathname(&self) -> &str {
        &self.pathname.raw
    }

    /// Compiled search pattern string.
    pub fn search(&self) -> &str {
        &self.search.raw
    }

    /// Compiled hash pattern string.
    pub fn hash(&self) -> &str {
        &self.hash.raw
    }

    #[allow(clippy::too_many_arguments)]
    fn match_components(
        &self,
        protocol: &str,
        username: &str,
        password: &str,
        hostname: &str,
        port: &str,
        pathname: &str,
        search: &str,
        hash: &str,
    ) -> Option<UrlPatternResult> {
        Some(UrlPatternResult {
            protocol: self.protocol.exec(protocol)?,
            username: self.username.exec(username)?,
            password: self.password.exec(password)?,
            hostname: self.hostname.exec(hostname)?,
            port: self.port.exec(port)?,
            pathname: self.pathname.exec(pathname)?,
            search: self.search.exec(search)?,
            hash: self.hash.exec(hash)?,
        })
    }
}

struct ResolvedInit {
    protocol: String,
    username: String,
    password: String,
    hostname: String,
    port: String,
    pathname: String,
    search: String,
    hash: String,
}

fn apply_base_url(init: &UrlPatternInit, base: Option<&Url>) -> ResolvedInit {
    let base_port = base.and_then(Url::port).map(|p| p.to_string());
    let has_protocol = init.protocol.is_some();
    let has_authority = init.hostname.is_some() || init.port.is_some();
    let has_pathname = init.pathname.is_some();
    let has_search = init.search.is_some();

    let protocol = init
        .protocol
        .clone()
        .or_else(|| base.map(|u| u.scheme().to_owned()))
        .unwrap_or_else(|| "*".to_owned());
    let username = init
        .username
        .clone()
        .or_else(|| {
            if !has_protocol && !has_authority {
                base.map(|u| u.username().to_owned())
            } else {
                None
            }
        })
        .unwrap_or_else(|| "*".to_owned());
    let password = init
        .password
        .clone()
        .or_else(|| {
            if !has_protocol && !has_authority {
                base.and_then(Url::password).map(str::to_owned)
            } else {
                None
            }
        })
        .unwrap_or_else(|| "*".to_owned());
    let hostname = init
        .hostname
        .clone()
        .or_else(|| {
            if !has_protocol {
                base.and_then(Url::host_str).map(str::to_owned)
            } else {
                None
            }
        })
        .unwrap_or_else(|| "*".to_owned());
    let port = init
        .port
        .clone()
        .or_else(|| {
            if !has_protocol && init.hostname.is_none() {
                base_port
            } else {
                Some(String::new())
            }
        })
        .unwrap_or_default();
    let pathname = init
        .pathname
        .clone()
        .or_else(|| {
            if !has_protocol && !has_authority && !has_pathname {
                base.map(|u| u.path().to_owned())
            } else {
                None
            }
        })
        .unwrap_or_else(|| "*".to_owned());
    let search = init
        .search
        .clone()
        .or_else(|| {
            if !has_protocol && !has_authority && !has_pathname && !has_search {
                base.and_then(Url::query).map(str::to_owned)
            } else {
                None
            }
        })
        .unwrap_or_else(|| "*".to_owned());
    let hash = init.hash.clone().unwrap_or_else(|| "*".to_owned());

    ResolvedInit {
        protocol,
        username,
        password,
        hostname,
        port,
        pathname,
        search,
        hash,
    }
}

fn strip_prefix_opt(value: &str, ch: char) -> &str {
    value.strip_prefix(ch).unwrap_or(value)
}

fn resolve_input_url(input: &str, base_url: Option<&str>) -> Result<Url, UrlPatternError> {
    if let Some(base) = base_url {
        let base_parsed =
            Url::parse(base).map_err(|e| UrlPatternError::InvalidUrl(e.to_string()))?;
        base_parsed
            .join(input)
            .map_err(|e| UrlPatternError::InvalidUrl(e.to_string()))
    } else {
        Url::parse(input).map_err(|e| UrlPatternError::InvalidUrl(e.to_string()))
    }
}

fn parse_pattern_string(
    input: &str,
    base_url: Option<&str>,
) -> Result<UrlPatternInit, UrlPatternError> {
    if input.len() > MAX_PATTERN_LEN {
        return Err(UrlPatternError::InvalidPattern(
            "pattern exceeds length limit".to_owned(),
        ));
    }
    let mut init = UrlPatternInit {
        base_url: base_url.map(str::to_owned),
        ..UrlPatternInit::default()
    };

    let (before_hash, hash_part) = split_unbraced_once(input, '#');
    if let Some(h) = hash_part {
        init.hash = Some(h.to_owned());
    }
    let (before_search, search_part) = split_query_once(before_hash);
    if let Some(s) = search_part {
        init.search = Some(s.to_owned());
    }

    if let Some(scheme_end) = before_search.find("://") {
        let scheme = &before_search[..scheme_end];
        init.protocol = Some(scheme.to_owned());
        let rest = &before_search[scheme_end + 3..];
        let (authority, path) = split_authority_and_path(rest);
        parse_authority(authority, &mut init)?;
        init.pathname = Some(if path.is_empty() {
            "/".to_owned()
        } else {
            path.to_owned()
        });
    } else if before_search.starts_with('/') {
        init.pathname = Some(before_search.to_owned());
    } else if !before_search.is_empty() {
        let base = match base_url {
            Some(b) => Some(Url::parse(b).map_err(|e| UrlPatternError::InvalidUrl(e.to_string()))?),
            None => None,
        };
        if let Some(b) = base {
            let mut joined = b.path().to_owned();
            if let Some(idx) = joined.rfind('/') {
                joined.truncate(idx + 1);
            } else {
                joined.push('/');
            }
            joined.push_str(before_search);
            init.pathname = Some(joined);
        } else {
            init.pathname = Some(before_search.to_owned());
        }
    }
    Ok(init)
}

fn split_query_once(input: &str) -> (&str, Option<&str>) {
    let mut escaped = false;
    let mut paren_depth = 0usize;
    let mut bracket_depth = 0usize;
    let mut in_named_group = false;
    let mut prev_is_group_end = false;
    for (idx, ch) in input.char_indices() {
        if escaped {
            escaped = false;
            in_named_group = false;
            prev_is_group_end = false;
            continue;
        }
        if ch == '?' && paren_depth == 0 && bracket_depth == 0 {
            if in_named_group || prev_is_group_end {
                in_named_group = false;
                prev_is_group_end = false;
                continue;
            }
            return (&input[..idx], Some(&input[idx + 1..]));
        }
        match ch {
            '\\' => {
                escaped = true;
                in_named_group = false;
                prev_is_group_end = false;
            }
            '(' => {
                paren_depth = paren_depth.saturating_add(1);
                in_named_group = false;
                prev_is_group_end = false;
            }
            ')' => {
                paren_depth = paren_depth.saturating_sub(1);
                in_named_group = false;
                prev_is_group_end = paren_depth == 0;
            }
            '[' => {
                bracket_depth = bracket_depth.saturating_add(1);
                in_named_group = false;
                prev_is_group_end = false;
            }
            ']' => {
                bracket_depth = bracket_depth.saturating_sub(1);
                in_named_group = false;
                prev_is_group_end = false;
            }
            ':' if paren_depth == 0 && bracket_depth == 0 => {
                in_named_group = true;
                prev_is_group_end = false;
            }
            c if in_named_group && (c.is_ascii_alphanumeric() || c == '_') => {
                prev_is_group_end = false;
            }
            '}' | '*' if paren_depth == 0 && bracket_depth == 0 => {
                in_named_group = false;
                prev_is_group_end = true;
            }
            _ => {
                in_named_group = false;
                prev_is_group_end = false;
            }
        }
    }
    (input, None)
}

fn split_unbraced_once(input: &str, needle: char) -> (&str, Option<&str>) {
    let mut escaped = false;
    let mut paren_depth = 0usize;
    let mut bracket_depth = 0usize;
    for (idx, ch) in input.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match ch {
            '\\' => escaped = true,
            '(' => paren_depth = paren_depth.saturating_add(1),
            ')' => paren_depth = paren_depth.saturating_sub(1),
            '[' => bracket_depth = bracket_depth.saturating_add(1),
            ']' => bracket_depth = bracket_depth.saturating_sub(1),
            c if c == needle && paren_depth == 0 && bracket_depth == 0 => {
                return (&input[..idx], Some(&input[idx + c.len_utf8()..]));
            }
            _ => {}
        }
    }
    (input, None)
}

fn split_authority_and_path(rest: &str) -> (&str, &str) {
    let mut escaped = false;
    let mut paren_depth = 0usize;
    for (idx, ch) in rest.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match ch {
            '\\' => escaped = true,
            '(' => paren_depth = paren_depth.saturating_add(1),
            ')' => paren_depth = paren_depth.saturating_sub(1),
            '/' if paren_depth == 0 => return (&rest[..idx], &rest[idx..]),
            _ => {}
        }
    }
    (rest, "")
}

fn parse_authority(authority: &str, init: &mut UrlPatternInit) -> Result<(), UrlPatternError> {
    let (userinfo, hostport) = match authority.rfind('@') {
        Some(idx) => (Some(&authority[..idx]), &authority[idx + 1..]),
        None => (None, authority),
    };
    if let Some(info) = userinfo {
        let (user, pass) = match info.split_once(':') {
            Some((u, p)) => (u, p),
            None => (info, ""),
        };
        init.username = Some(user.to_owned());
        init.password = Some(pass.to_owned());
    }
    if hostport.starts_with('[') {
        if let Some(end) = hostport.find(']') {
            init.hostname = Some(hostport[..=end].to_owned());
            let after = &hostport[end + 1..];
            if let Some(port) = after.strip_prefix(':') {
                init.port = Some(port.to_owned());
            } else if !after.is_empty() {
                return Err(UrlPatternError::InvalidPattern(
                    "invalid IPv6 host".to_owned(),
                ));
            }
            return Ok(());
        }
        return Err(UrlPatternError::InvalidPattern(
            "unclosed IPv6 host".to_owned(),
        ));
    }
    let (host, port) = split_host_port(hostport);
    init.hostname = Some(host.to_owned());
    if let Some(p) = port {
        init.port = Some(p.to_owned());
    } else if hostport.ends_with(':') {
        init.port = Some(String::new());
    }
    Ok(())
}

fn split_host_port(hostport: &str) -> (&str, Option<&str>) {
    let mut escaped = false;
    let mut paren_depth = 0usize;
    for (idx, ch) in hostport.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match ch {
            '\\' => escaped = true,
            '(' => paren_depth = paren_depth.saturating_add(1),
            ')' => paren_depth = paren_depth.saturating_sub(1),
            ':' if paren_depth == 0 => {
                let next = hostport[idx + 1..].chars().next();
                if matches!(next, Some(c) if c.is_ascii_digit() || c == '*' || c == '(') {
                    return (&hostport[..idx], Some(&hostport[idx + 1..]));
                }
            }
            _ => {}
        }
    }
    (hostport, None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pathname_named_group_and_wildcard() {
        let pattern = UrlPattern::new("https://example.com/users/:id/files/*", None).unwrap();
        let res = pattern
            .exec("https://example.com/users/42/files/docs/a.pdf", None)
            .unwrap();
        assert_eq!(res.pathname.groups.get("id"), Some(&Some("42".to_owned())));
        assert_eq!(
            res.pathname.groups.get("0"),
            Some(&Some("docs/a.pdf".to_owned()))
        );
        assert!(!pattern.test("https://example.com/posts/42/files/a.pdf", None));
    }

    #[test]
    fn custom_regex_and_unnamed_groups() {
        let pattern = UrlPattern::new("https://example.com/items/:id(\\d+)/(\\w+)", None).unwrap();
        let res = pattern
            .exec("https://example.com/items/123/widget", None)
            .unwrap();
        assert_eq!(res.pathname.groups.get("id"), Some(&Some("123".to_owned())));
        assert_eq!(
            res.pathname.groups.get("0"),
            Some(&Some("widget".to_owned()))
        );
        assert!(!pattern.test("https://example.com/items/abc/widget", None));
    }

    #[test]
    fn base_url_inheritance_and_init() {
        let pattern =
            UrlPattern::new("/api/:ver/users/:id?", Some("https://api.example.com")).unwrap();
        let res = pattern
            .exec("/api/v2/users", Some("https://api.example.com"))
            .unwrap();
        assert_eq!(res.hostname.input, "api.example.com");
        assert_eq!(res.pathname.groups.get("ver"), Some(&Some("v2".to_owned())));
        assert_eq!(res.pathname.groups.get("id"), Some(&None));
        assert!(!pattern.test("https://other.example.com/api/v2/users", None));
    }

    #[test]
    fn hostname_subdomain_wildcard() {
        let pattern = UrlPattern::new("https://*.example.com/*", None).unwrap();
        let res = pattern
            .exec("https://app.staging.example.com/home", None)
            .unwrap();
        assert_eq!(
            res.hostname.groups.get("0"),
            Some(&Some("app.staging".to_owned()))
        );
        assert!(!pattern.test("https://example.org/home", None));
    }

    #[test]
    fn search_and_hash_matching() {
        let pattern = UrlPattern::new(
            "https://example.com/search?q=:query#section-:num(\\d+)",
            None,
        )
        .unwrap();
        let res = pattern
            .exec("https://example.com/search?q=rust#section-7", None)
            .unwrap();
        assert_eq!(
            res.search.groups.get("query"),
            Some(&Some("rust".to_owned()))
        );
        assert_eq!(res.hash.groups.get("num"), Some(&Some("7".to_owned())));
        assert!(!pattern.test("https://example.com/search?q=rust#section-abc", None));
    }

    #[test]
    fn escaped_literal_and_modifiers() {
        let pattern = UrlPattern::new("https://example.com/a\\:b/:rest+", None).unwrap();
        assert!(pattern.test("https://example.com/a:b/one/two", None));
        assert!(!pattern.test("https://example.com/a:b", None));
    }
}
