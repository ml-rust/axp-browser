//! Serialization and manifest helpers for persistent [`super::CookieJar`] storage.

use crate::error::NetError;
use crate::storage::PartitionedStorage;

use super::parse::{Cookie, SameSite};

pub(super) const COOKIE_STORAGE_KEY: &str = "__axp_cookies_v1";
pub(super) const COOKIE_MANIFEST_TOP_SITE: &str = "__axp_cookie_manifest__";

pub(super) fn read_cookie_manifest(
    storage: &PartitionedStorage,
    profile_id: &str,
) -> Result<Vec<(String, String)>, NetError> {
    let Some(bytes) = storage.get(COOKIE_MANIFEST_TOP_SITE, profile_id, COOKIE_STORAGE_KEY)? else {
        return Ok(Vec::new());
    };
    let text = std::str::from_utf8(&bytes)
        .map_err(|err| storage_err(format!("invalid UTF-8 in cookie manifest: {err}")))?;
    text.lines()
        .filter(|l| !l.is_empty())
        .map(|line| {
            let (top, origin) = line
                .split_once('\t')
                .ok_or_else(|| storage_err("corrupt cookie manifest entry"))?;
            Ok((unescape_field(top), unescape_field(origin)))
        })
        .collect()
}

pub(super) fn encode_cookie_bucket(cookies: &[&Cookie]) -> String {
    cookies
        .iter()
        .map(|c| {
            let ss = match c.same_site {
                SameSite::Strict => 'S',
                SameSite::Lax => 'L',
                SameSite::None => 'N',
            };
            format!(
                "{}\t{}\t{}\t{}\t{}\t{}\t{ss}\t{}\t{}",
                escape_field(&c.name),
                escape_field(&c.value),
                c.domain.as_deref().map_or_else(String::new, escape_field),
                escape_field(&c.path),
                u8::from(c.secure),
                u8::from(c.http_only),
                c.max_age_secs.map_or_else(String::new, |v| v.to_string()),
                c.expires_at_unix
                    .map_or_else(String::new, |v| v.to_string()),
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub(super) fn decode_cookie_bucket(bytes: &[u8]) -> Result<Vec<Cookie>, NetError> {
    let text = std::str::from_utf8(bytes)
        .map_err(|err| storage_err(format!("invalid UTF-8 in cookie bucket: {err}")))?;
    text.lines()
        .filter(|l| !l.is_empty())
        .map(decode_cookie_line)
        .collect()
}

fn decode_cookie_line(line: &str) -> Result<Cookie, NetError> {
    let fields: Vec<&str> = line.split('\t').collect();
    let [
        name,
        value,
        domain,
        path,
        secure,
        http_only,
        ss,
        max_age,
        expires,
    ] = fields.as_slice()
    else {
        return Err(storage_err("corrupt cookie record field count"));
    };
    let same_site = match *ss {
        "S" => SameSite::Strict,
        "L" => SameSite::Lax,
        "N" => SameSite::None,
        _ => return Err(storage_err("corrupt cookie SameSite value")),
    };
    let flag = |s: &str| match s {
        "0" => Ok(false),
        "1" => Ok(true),
        _ => Err(storage_err("corrupt cookie boolean flag")),
    };
    let opt_i64 = |s: &str| -> Result<Option<i64>, NetError> {
        (!s.is_empty())
            .then(|| s.parse::<i64>())
            .transpose()
            .map_err(|_| storage_err("corrupt cookie integer field"))
    };
    Ok(Cookie {
        name: unescape_field(name),
        value: unescape_field(value),
        domain: (!domain.is_empty()).then(|| unescape_field(domain)),
        path: unescape_field(path),
        secure: flag(secure)?,
        http_only: flag(http_only)?,
        same_site,
        max_age_secs: opt_i64(max_age)?,
        expires_at_unix: opt_i64(expires)?,
    })
}

pub(super) fn escape_field(raw: &str) -> String {
    raw.replace('\\', "\\\\")
        .replace('\t', "\\t")
        .replace('\n', "\\n")
        .replace('\r', "\\r")
}

fn unescape_field(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            out.push(ch);
            continue;
        }
        match chars.next() {
            Some('t') => out.push('\t'),
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some('\\') | None => out.push('\\'),
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
        }
    }
    out
}

fn storage_err(message: impl Into<String>) -> NetError {
    NetError::Storage {
        message: message.into(),
    }
}
