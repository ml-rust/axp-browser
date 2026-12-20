//! URL tracking-parameter stripping for outbound requests and redirects.

use axp_browser_proto::ShieldMode;
use url::Url;

const STANDARD_PARAMS: &[&str] = &[
    "fbclid", "gclid", "yclid", "mc_cid", "mc_eid", "igshid", "si", "ref_src",
];

const STRICT_EXTRA_PARAMS: &[&str] = &[
    "dclid",
    "gbraid",
    "wbraid",
    "msclkid",
    "twclid",
    "ttclid",
    "li_fat_id",
    "s_kwcid",
    "mkt_tok",
    "oly_anon_id",
    "oly_enc_id",
    "rb_clickid",
    "vero_id",
    "_hsenc",
    "_hsmi",
    "hsctatracking",
    "spm",
    "ref",
    "ref_url",
    "source",
    "ncid",
    "ocid",
    "sr_share",
    "guccounter",
    "guce_referrer",
    "guce_referrer_sig",
];

const SITE_SCOPED_PARAMS: &[(&str, &[&str])] = &[
    (
        "youtube.com",
        &["pp", "feature", "kw", "ab_channel", "embeds_referring_euri"],
    ),
    ("youtu.be", &["feature", "pp"]),
    (
        "amazon.",
        &["tag", "linkcode", "camp", "creative", "ascsubtag"],
    ),
    ("reddit.com", &["share_id", "context", "rdt"]),
    ("x.com", &["s", "t"]),
    ("twitter.com", &["s", "t"]),
];

/// Strip known tracking query parameters from `url` according to `shield_mode`.
///
/// Returns the number of removed query parameters. Returns `0` immediately when
/// `shield_mode` is [`ShieldMode::Off`]. Clears the query component completely
/// when no non-tracking parameters remain.
pub fn strip_tracking_params(
    url: &mut Url,
    top_site: Option<&str>,
    shield_mode: ShieldMode,
) -> usize {
    if shield_mode == ShieldMode::Off {
        return 0;
    }
    let raw_query = match url.query() {
        Some(q) => q,
        None => return 0,
    };

    let url_host = url.host_str().map(str::to_ascii_lowercase);
    let site_host = top_site.and_then(extract_host);

    let mut kept_raw: Vec<&str> = Vec::new();
    let mut removed = 0usize;

    for segment in raw_query.split('&') {
        if segment.is_empty() {
            kept_raw.push(segment);
            continue;
        }
        let raw_key = segment.split_once('=').map_or(segment, |(k, _)| k);
        let decoded_key = url::form_urlencoded::parse(raw_key.as_bytes())
            .next()
            .map_or_else(|| raw_key.to_owned(), |(k, _)| k.into_owned());
        let lower_key = decoded_key.to_ascii_lowercase();
        if should_strip_param(
            &lower_key,
            shield_mode,
            url_host.as_deref(),
            site_host.as_deref(),
        ) {
            removed = removed.saturating_add(1);
        } else {
            kept_raw.push(segment);
        }
    }

    if removed == 0 {
        return 0;
    }

    if kept_raw.is_empty() {
        url.set_query(None);
    } else {
        let new_query = kept_raw.join("&");
        url.set_query(Some(&new_query));
    }
    removed
}

fn should_strip_param(
    lower_key: &str,
    shield_mode: ShieldMode,
    url_host: Option<&str>,
    site_host: Option<&str>,
) -> bool {
    if lower_key.starts_with("utm_") || STANDARD_PARAMS.contains(&lower_key) {
        return true;
    }
    if shield_mode == ShieldMode::Strict && STRICT_EXTRA_PARAMS.contains(&lower_key) {
        return true;
    }
    is_site_scoped_tracking_param(lower_key, url_host, site_host)
}

fn is_site_scoped_tracking_param(
    lower_key: &str,
    url_host: Option<&str>,
    site_host: Option<&str>,
) -> bool {
    for (pattern, params) in SITE_SCOPED_PARAMS {
        let host_matches = url_host.is_some_and(|h| host_matches_pattern(h, pattern))
            || site_host.is_some_and(|h| host_matches_pattern(h, pattern));
        if host_matches && params.contains(&lower_key) {
            return true;
        }
    }
    false
}

fn host_matches_pattern(host: &str, pattern: &str) -> bool {
    if pattern.ends_with('.') {
        host.starts_with(pattern) || host.contains(&format!(".{pattern}"))
    } else {
        host == pattern || host.ends_with(&format!(".{pattern}"))
    }
}

fn extract_host(raw: &str) -> Option<String> {
    if let Ok(parsed) = Url::parse(raw) {
        return parsed.host_str().map(str::to_ascii_lowercase);
    }
    let trimmed = raw.trim().trim_end_matches('.').to_ascii_lowercase();
    (!trimmed.is_empty()).then_some(trimmed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn off_mode_is_a_noop() -> Result<(), url::ParseError> {
        let mut url = Url::parse("https://example.test/page?utm_source=news&fbclid=abc&keep=1")?;
        let removed = strip_tracking_params(&mut url, None, ShieldMode::Off);
        assert_eq!(removed, 0);
        assert_eq!(
            url.as_str(),
            "https://example.test/page?utm_source=news&fbclid=abc&keep=1"
        );
        Ok(())
    }

    #[test]
    fn standard_strips_known_params_and_preserves_order() -> Result<(), url::ParseError> {
        let mut url = Url::parse(
            "https://example.test/search?q=rust&utm_source=x&fbclid=1&page=2&gclid=2&mc_cid=3&mc_eid=4&igshid=5&si=6&ref_src=7&yclid=8&sort=asc",
        )?;
        let removed = strip_tracking_params(&mut url, None, ShieldMode::Standard);
        assert_eq!(removed, 9);
        assert_eq!(
            url.as_str(),
            "https://example.test/search?q=rust&page=2&sort=asc"
        );
        Ok(())
    }

    #[test]
    fn clears_query_when_only_tracking_params_remain() -> Result<(), url::ParseError> {
        let mut url = Url::parse("https://example.test/article?utm_medium=email&fbclid=xyz")?;
        let removed = strip_tracking_params(&mut url, None, ShieldMode::Standard);
        assert_eq!(removed, 2);
        assert_eq!(url.query(), None);
        assert_eq!(url.as_str(), "https://example.test/article");
        Ok(())
    }

    #[test]
    fn strict_strips_extra_params_and_site_scoped_rules() -> Result<(), url::ParseError> {
        let mut general = Url::parse("https://example.test/p?msclkid=1&ref=nav&id=42")?;
        assert_eq!(
            strip_tracking_params(&mut general, None, ShieldMode::Standard),
            0
        );
        assert_eq!(
            strip_tracking_params(&mut general, None, ShieldMode::Strict),
            2
        );
        assert_eq!(general.as_str(), "https://example.test/p?id=42");

        let mut yt = Url::parse("https://www.youtube.com/watch?v=abc&pp=xyz&feature=share")?;
        assert_eq!(
            strip_tracking_params(&mut yt, Some("https://youtube.com"), ShieldMode::Standard),
            2
        );
        assert_eq!(yt.as_str(), "https://www.youtube.com/watch?v=abc");

        // Trailing-dot pattern must not match prefixed lookalike hosts.
        let mut lookalike = Url::parse("https://evil-amazon.com/dp/123?tag=keepme")?;
        assert_eq!(
            strip_tracking_params(&mut lookalike, None, ShieldMode::Standard),
            0
        );
        assert_eq!(
            lookalike.as_str(),
            "https://evil-amazon.com/dp/123?tag=keepme"
        );
        Ok(())
    }

    #[test]
    fn preserves_percent_20_and_bare_flags_verbatim() -> Result<(), url::ParseError> {
        let mut url =
            Url::parse("https://example.test/search?q=hello%20world&flag&utm_source=news&page=2")?;
        let removed = strip_tracking_params(&mut url, None, ShieldMode::Standard);
        assert_eq!(removed, 1);
        assert_eq!(
            url.as_str(),
            "https://example.test/search?q=hello%20world&flag&page=2"
        );
        Ok(())
    }
}
