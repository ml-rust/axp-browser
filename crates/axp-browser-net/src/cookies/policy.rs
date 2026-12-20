//! Cookie retention caps, third-party policy helpers, and `Clear-Site-Data` parsing.

/// Default maximum lifetime for JavaScript-written cookies (7 days in seconds).
pub const DEFAULT_JS_COOKIE_MAX_AGE_SECS: u64 = 7 * 24 * 60 * 60;

/// Default maximum lifetime for first-party HTTP cookies (30 days in seconds).
pub const DEFAULT_FIRST_PARTY_COOKIE_MAX_AGE_SECS: u64 = 30 * 24 * 60 * 60;

/// Lifetime caps applied to cookies stored in [`super::CookieJar`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CookieRetentionConfig {
    /// Maximum lifetime in seconds for cookies created via JavaScript.
    pub js_max_age_secs: u64,
    /// Maximum lifetime in seconds for first-party cookies.
    pub first_party_max_age_secs: u64,
}

impl Default for CookieRetentionConfig {
    fn default() -> Self {
        Self {
            js_max_age_secs: DEFAULT_JS_COOKIE_MAX_AGE_SECS,
            first_party_max_age_secs: DEFAULT_FIRST_PARTY_COOKIE_MAX_AGE_SECS,
        }
    }
}

/// Parsed directives from an HTTP `Clear-Site-Data` response header.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ClearSiteDataDirective {
    /// Clear cookies for the responding origin (`"cookies"` or `"*"`).
    pub cookies: bool,
    /// Clear site storage for the responding origin (`"storage"` or `"*"`).
    pub storage: bool,
    /// Clear cached resources for the responding origin (`"cache"` or `"*"`).
    pub cache: bool,
}

impl ClearSiteDataDirective {
    /// Return `true` when no supported directive was enabled.
    #[must_use]
    pub const fn is_empty(self) -> bool {
        !self.cookies && !self.storage && !self.cache
    }
}

/// Parse a `Clear-Site-Data` header value, honoring `"cookies"`, `"storage"`,
/// `"cache"`, and `"*"`.
///
/// Unquoted tokens and unknown directives are ignored per RFC/W3C spec.
#[must_use]
pub fn parse_clear_site_data(header_value: &str) -> ClearSiteDataDirective {
    let mut directive = ClearSiteDataDirective::default();
    for raw_token in header_value.split(',') {
        let token = raw_token.trim();
        let Some(inner) = token.strip_prefix('"').and_then(|s| s.strip_suffix('"')) else {
            continue;
        };
        match inner {
            "cookies" => directive.cookies = true,
            "storage" => directive.storage = true,
            "cache" => directive.cache = true,
            "*" => {
                directive.cookies = true;
                directive.storage = true;
                directive.cache = true;
            }
            _ => {}
        }
    }
    directive
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_clear_site_data_directives() {
        assert_eq!(
            parse_clear_site_data(r#""cookies", "cache""#),
            ClearSiteDataDirective {
                cookies: true,
                storage: false,
                cache: true,
            }
        );
        assert_eq!(
            parse_clear_site_data(r#""*""#),
            ClearSiteDataDirective {
                cookies: true,
                storage: true,
                cache: true,
            }
        );
        // Unquoted tokens are ignored.
        assert!(parse_clear_site_data("cookies, storage").is_empty());
        assert!(parse_clear_site_data(r#""unknown""#).is_empty());
    }
}
