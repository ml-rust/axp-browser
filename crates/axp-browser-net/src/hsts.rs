//! HTTP Strict Transport Security (HSTS) preload table and persistent dynamic store.

use std::collections::HashMap;
use std::net::IpAddr;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use redb::{Database, ReadableTable, TableDefinition};
use url::Url;

use crate::error::NetError;

const HSTS_TABLE: TableDefinition<&str, (u64, bool)> = TableDefinition::new("hsts_entries");

/// Compiled static preload list of high-value HSTS hosts (`includeSubDomains = true`).
const STATIC_PRELOAD_HOSTS: &[&str] = &[
    "google.com",
    "googleapis.com",
    "gstatic.com",
    "github.com",
    "githubusercontent.com",
    "cloudflare.com",
    "mozilla.org",
    "wikipedia.org",
    "wikimedia.org",
    "apple.com",
    "icloud.com",
    "microsoft.com",
    "live.com",
    "stripe.com",
    "paypal.com",
    "twitter.com",
    "x.com",
    "facebook.com",
    "instagram.com",
    "linkedin.com",
    "reddit.com",
    "dropbox.com",
    "1password.com",
    "bitwarden.com",
    "signal.org",
    "proton.me",
    "protonmail.com",
    "fastly.net",
    "netlify.app",
    "vercel.app",
    "pages.dev",
    "crates.io",
    "rust-lang.org",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct HstsEntry {
    expires_at_epoch_secs: u64,
    include_subdomains: bool,
}

/// HSTS policy store combining a static preload list with dynamic header-learned entries.
pub struct HstsStore {
    dynamic: HashMap<String, HstsEntry>,
    db: Option<Database>,
}

impl std::fmt::Debug for HstsStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HstsStore")
            .field("dynamic_count", &self.dynamic.len())
            .field("persistent", &self.db.is_some())
            .finish()
    }
}

impl Default for HstsStore {
    fn default() -> Self {
        Self::in_memory()
    }
}

impl HstsStore {
    /// Construct an in-memory HSTS store for disposable profiles or tests.
    #[must_use]
    pub fn in_memory() -> Self {
        Self {
            dynamic: HashMap::new(),
            db: None,
        }
    }

    /// Open or create a persistent `hsts.redb` store at `path`.
    pub fn open_persistent(path: &Path) -> Result<Self, NetError> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent).map_err(|err| NetError::Storage {
                message: err.to_string(),
            })?;
        }
        let db = Database::create(path).map_err(map_storage_err)?;
        let write_txn = db.begin_write().map_err(map_storage_err)?;
        {
            let _ = write_txn.open_table(HSTS_TABLE).map_err(map_storage_err)?;
        }
        write_txn.commit().map_err(map_storage_err)?;

        let mut dynamic = HashMap::new();
        let now = now_epoch_secs();
        let read_txn = db.begin_read().map_err(map_storage_err)?;
        let table = read_txn.open_table(HSTS_TABLE).map_err(map_storage_err)?;
        for entry in table.iter().map_err(map_storage_err)? {
            let (host_guard, val_guard) = entry.map_err(map_storage_err)?;
            let (expires_at, include_subdomains) = val_guard.value();
            if expires_at > now {
                dynamic.insert(
                    host_guard.value().to_owned(),
                    HstsEntry {
                        expires_at_epoch_secs: expires_at,
                        include_subdomains,
                    },
                );
            }
        }

        Ok(Self {
            dynamic,
            db: Some(db),
        })
    }

    /// Return `true` when `host` is covered by the static preload list or an active dynamic entry.
    #[must_use]
    pub fn is_hsts_host(&self, host: &str) -> bool {
        let Some(normalized) = normalize_eligible_host(host) else {
            return false;
        };
        self.is_hsts_host_at(&normalized, now_epoch_secs())
    }

    /// Upgrade `url` from `http` to `https` in place when its host is covered by HSTS.
    ///
    /// Never upgrades IP literals, `localhost`, or non-`http` URLs. Clears explicit port `80`
    /// after upgrading so HTTPS uses its default port.
    pub fn upgrade_if_required(&self, url: &mut Url) -> bool {
        if url.scheme() != "http" {
            return false;
        }
        let Some(raw_host) = url.host_str() else {
            return false;
        };
        if !self.is_hsts_host(raw_host) {
            return false;
        }
        let clear_port = url.port() == Some(80);
        if url.set_scheme("https").is_err() {
            return false;
        }
        if clear_port {
            let _ = url.set_port(None);
        }
        true
    }

    /// Parse and apply a `Strict-Transport-Security` response header for `host`.
    ///
    /// A `max-age=0` directive removes any dynamic entry for `host` without affecting
    /// the static preload list.
    pub fn record_header(&mut self, host: &str, header_value: &str) -> Result<(), NetError> {
        let Some(normalized) = normalize_eligible_host(host) else {
            return Ok(());
        };
        let Some((max_age, include_subdomains)) = parse_hsts_header(header_value) else {
            return Ok(());
        };
        if max_age == 0 {
            self.remove_persisted(&normalized)?;
            self.dynamic.remove(&normalized);
            return Ok(());
        }
        let expires_at = now_epoch_secs().saturating_add(max_age);
        let entry = HstsEntry {
            expires_at_epoch_secs: expires_at,
            include_subdomains,
        };
        self.persist_entry(&normalized, entry)?;
        self.dynamic.insert(normalized, entry);
        Ok(())
    }

    fn is_hsts_host_at(&self, normalized_host: &str, now: u64) -> bool {
        if is_preloaded(normalized_host) {
            return true;
        }
        if let Some(entry) = self.dynamic.get(normalized_host)
            && entry.expires_at_epoch_secs > now
        {
            return true;
        }
        let mut cursor = normalized_host;
        while let Some((_, parent)) = cursor.split_once('.') {
            if let Some(entry) = self.dynamic.get(parent)
                && entry.include_subdomains
                && entry.expires_at_epoch_secs > now
            {
                return true;
            }
            cursor = parent;
        }
        false
    }

    fn persist_entry(&self, host: &str, entry: HstsEntry) -> Result<(), NetError> {
        let Some(db) = &self.db else {
            return Ok(());
        };
        let write_txn = db.begin_write().map_err(map_storage_err)?;
        {
            let mut table = write_txn.open_table(HSTS_TABLE).map_err(map_storage_err)?;
            table
                .insert(
                    host,
                    (entry.expires_at_epoch_secs, entry.include_subdomains),
                )
                .map_err(map_storage_err)?;
        }
        write_txn.commit().map_err(map_storage_err)
    }

    fn remove_persisted(&self, host: &str) -> Result<(), NetError> {
        let Some(db) = &self.db else {
            return Ok(());
        };
        let write_txn = db.begin_write().map_err(map_storage_err)?;
        {
            let mut table = write_txn.open_table(HSTS_TABLE).map_err(map_storage_err)?;
            table.remove(host).map_err(map_storage_err)?;
        }
        write_txn.commit().map_err(map_storage_err)
    }
}

fn is_preloaded(normalized_host: &str) -> bool {
    STATIC_PRELOAD_HOSTS.iter().any(|preloaded| {
        normalized_host == *preloaded
            || normalized_host
                .strip_suffix(preloaded)
                .is_some_and(|prefix| prefix.ends_with('.'))
    })
}

fn normalize_eligible_host(host: &str) -> Option<String> {
    let trimmed = host
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .trim_end_matches('.')
        .to_ascii_lowercase();
    if trimmed.is_empty()
        || trimmed == "localhost"
        || trimmed.ends_with(".localhost")
        || trimmed.parse::<IpAddr>().is_ok()
    {
        return None;
    }
    Some(trimmed)
}

fn parse_hsts_header(header_value: &str) -> Option<(u64, bool)> {
    let mut max_age: Option<u64> = None;
    let mut include_subdomains = false;

    for raw_part in header_value.split(';') {
        let part = raw_part.trim();
        if part.is_empty() {
            continue;
        }
        if let Some((name, val)) = part.split_once('=') {
            if name.trim().eq_ignore_ascii_case("max-age") && max_age.is_none() {
                let unquoted = val.trim().trim_matches('"');
                let parsed = unquoted.parse::<u64>().ok()?;
                max_age = Some(parsed);
            }
        } else if part.eq_ignore_ascii_case("includesubdomains") {
            include_subdomains = true;
        }
    }

    max_age.map(|secs| (secs, include_subdomains))
}

fn now_epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn map_storage_err(err: impl std::fmt::Display) -> NetError {
    NetError::Storage {
        message: err.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preload_upgrades_http_and_clears_port_80() -> Result<(), url::ParseError> {
        let store = HstsStore::in_memory();
        let mut url = Url::parse("http://sub.github.com:80/org/repo?a=1")?;
        assert!(store.upgrade_if_required(&mut url));
        assert_eq!(url.as_str(), "https://sub.github.com/org/repo?a=1");

        let mut already_https = Url::parse("https://github.com/")?;
        assert!(!store.upgrade_if_required(&mut already_https));
        Ok(())
    }

    #[test]
    fn never_upgrades_ip_or_localhost() -> Result<(), url::ParseError> {
        let mut store = HstsStore::in_memory();
        let _ = store.record_header("127.0.0.1", "max-age=3600; includeSubDomains");
        let _ = store.record_header("localhost", "max-age=3600; includeSubDomains");

        for raw in [
            "http://127.0.0.1:8080/",
            "http://[::1]:8080/",
            "http://localhost:3000/",
            "http://app.localhost/",
        ] {
            let mut url = Url::parse(raw)?;
            assert!(
                !store.upgrade_if_required(&mut url),
                "should not upgrade {raw}"
            );
            assert_eq!(url.scheme(), "http");
        }
        Ok(())
    }

    #[test]
    fn dynamic_header_subdomains_and_expiry() -> Result<(), NetError> {
        let mut store = HstsStore::in_memory();
        store.record_header("Example.Test", "max-age=600; includeSubDomains")?;
        assert!(store.is_hsts_host("example.test"));
        assert!(store.is_hsts_host("api.example.test"));
        assert!(!store.is_hsts_host("notexample.test"));

        store.record_header("example.test", "max-age=0")?;
        assert!(!store.is_hsts_host("example.test"));
        assert!(!store.is_hsts_host("api.example.test"));

        // max-age=0 never removes static preload entries.
        store.record_header("github.com", "max-age=0")?;
        assert!(store.is_hsts_host("github.com"));
        Ok(())
    }

    #[test]
    fn persistent_redb_round_trip() -> Result<(), NetError> {
        let unique = format!(
            "axp-hsts-test-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        );
        let dir = std::env::temp_dir().join(unique);
        let path = dir.join("hsts.redb");

        {
            let mut store = HstsStore::open_persistent(&path)?;
            store.record_header("persist.example", "max-age=3600; includeSubDomains")?;
            assert!(store.is_hsts_host("sub.persist.example"));
        }

        {
            let reopened = HstsStore::open_persistent(&path)?;
            assert!(reopened.is_hsts_host("persist.example"));
            assert!(reopened.is_hsts_host("sub.persist.example"));
        }

        let _ = std::fs::remove_dir_all(&dir);
        Ok(())
    }
}
