//! Durable privacy configuration, cookie store, auth container, and passkey
//! storage for [`BrowserStore`].

use redb::ReadableTable;
use serde::{Deserialize, Serialize};

use crate::error::StoreError;
use crate::store::BrowserStore;
use crate::tables::{AUTH_CONTAINERS_TABLE, COOKIES_TABLE, PASSKEYS_TABLE, PRIVACY_CONFIG_TABLE};

const PRIVACY_CONFIG_KEY: &str = "default";

/// Durable singleton privacy configuration record.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct PrivacyConfigRecord {
    /// Active tracking protection mode.
    pub tracking_protection_mode: String,
    /// Whether the content blocker is globally enabled.
    pub content_blocker_enabled: bool,
    /// Sites for which the content blocker is disabled.
    pub content_blocker_disabled_sites: Vec<String>,
    /// Configured content blocker rules.
    pub content_blocker_rules: Vec<String>,
    /// Whether DNS-over-HTTPS (DoH) is enabled.
    pub doh_enabled: bool,
    /// Configured DNS-over-HTTPS provider URL or identifier.
    pub doh_provider: String,
    /// Active proxy mode.
    pub proxy_mode: String,
    /// Configured proxy server URL.
    pub proxy_url: String,
    /// Proxy bypass host/domain list.
    pub proxy_bypass: Vec<String>,
    /// Configured TLS certificate exceptions.
    pub tls_exceptions: Vec<String>,
    /// Active HTTP referrer policy.
    pub referrer_policy: String,
    /// Origins allowed third-party cookie exceptions.
    pub third_party_cookie_exceptions: Vec<String>,
    /// Unix timestamp in milliseconds of the last update.
    pub updated_at_ms: u64,
}

/// Durable stored cookie record.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct StoredCookieRecord {
    /// Unique cookie storage key.
    pub key: String,
    /// Cookie domain.
    pub domain: String,
    /// Cookie name.
    pub name: String,
    /// Cookie value.
    pub value: String,
    /// Cookie path.
    pub path: String,
    /// Whether the cookie requires HTTPS.
    pub secure: bool,
    /// Whether the cookie is HTTP-only.
    pub http_only: bool,
    /// SameSite attribute value.
    pub same_site: String,
    /// Optional expiration Unix timestamp in milliseconds.
    pub expires_ms: Option<u64>,
}

/// Durable auth isolation container record.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ContainerRecord {
    /// Unique container identifier.
    pub id: String,
    /// Display name of the container.
    pub name: String,
    /// Display color identifier or hex code.
    pub color: String,
    /// Tab identifiers currently assigned to this container.
    pub assigned_tabs: Vec<String>,
    /// Unix timestamp in milliseconds when the container was created.
    pub created_at_ms: u64,
}

/// Durable passkey metadata record (no private key material).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct PasskeyRecord {
    /// Unique passkey identifier.
    pub id: String,
    /// Relying party identifier (domain).
    pub rp_id: String,
    /// Account user name associated with the passkey.
    pub user_name: String,
    /// User-editable display label.
    pub label: String,
    /// Unix timestamp in milliseconds when the passkey was created.
    pub created_at_ms: u64,
}

impl BrowserStore {
    /// Read the durable privacy configuration record, if stored.
    pub fn get_privacy_config(&self) -> Result<Option<PrivacyConfigRecord>, StoreError> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(PRIVACY_CONFIG_TABLE)?;
        let Some(guard) = table.get(PRIVACY_CONFIG_KEY)? else {
            return Ok(None);
        };
        let rec: PrivacyConfigRecord = serde_json::from_slice(guard.value())?;
        Ok(Some(rec))
    }

    /// Atomically insert or update the singleton privacy configuration record.
    pub fn put_privacy_config(&self, rec: &PrivacyConfigRecord) -> Result<(), StoreError> {
        let payload = serde_json::to_vec(rec)?;
        let write_txn = self.db.begin_write()?;
        {
            let mut table = write_txn.open_table(PRIVACY_CONFIG_TABLE)?;
            table.insert(PRIVACY_CONFIG_KEY, payload.as_slice())?;
        }
        write_txn.commit()?;
        Ok(())
    }

    /// Atomically insert or update a cookie record keyed by `rec.key`.
    pub fn put_cookie(&self, rec: &StoredCookieRecord) -> Result<(), StoreError> {
        let payload = serde_json::to_vec(rec)?;
        let write_txn = self.db.begin_write()?;
        {
            let mut table = write_txn.open_table(COOKIES_TABLE)?;
            table.insert(rec.key.as_str(), payload.as_slice())?;
        }
        write_txn.commit()?;
        Ok(())
    }

    /// List all stored cookie records.
    pub fn list_cookies(&self) -> Result<Vec<StoredCookieRecord>, StoreError> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(COOKIES_TABLE)?;
        let mut out = Vec::new();
        for row in table.iter()? {
            let (_, val) = row?;
            let rec: StoredCookieRecord = serde_json::from_slice(val.value())?;
            out.push(rec);
        }
        Ok(out)
    }

    /// Atomically delete a cookie record by `key`.
    ///
    /// Returns `true` if a cookie existed and was removed.
    pub fn delete_cookie(&self, key: &str) -> Result<bool, StoreError> {
        let write_txn = self.db.begin_write()?;
        let removed = {
            let mut table = write_txn.open_table(COOKIES_TABLE)?;
            table.remove(key)?.is_some()
        };
        write_txn.commit()?;
        Ok(removed)
    }

    /// Atomically clear stored cookies, optionally restricted to `domain`.
    ///
    /// Returns the number of cookies removed.
    pub fn clear_cookies(&self, domain: Option<&str>) -> Result<u64, StoreError> {
        let write_txn = self.db.begin_write()?;
        let removed = {
            let mut table = write_txn.open_table(COOKIES_TABLE)?;
            let mut keys_to_remove = Vec::new();
            for row in table.iter()? {
                let (k, v) = row?;
                let should_remove = match domain {
                    None => true,
                    Some(target) => {
                        let rec: StoredCookieRecord = serde_json::from_slice(v.value())?;
                        rec.domain == target
                    }
                };
                if should_remove {
                    keys_to_remove.push(k.value().to_owned());
                }
            }
            let count = keys_to_remove.len() as u64;
            for key in keys_to_remove {
                table.remove(key.as_str())?;
            }
            count
        };
        write_txn.commit()?;
        Ok(removed)
    }

    /// Atomically insert or update a container record keyed by `rec.id`.
    pub fn put_container(&self, rec: &ContainerRecord) -> Result<(), StoreError> {
        let payload = serde_json::to_vec(rec)?;
        let write_txn = self.db.begin_write()?;
        {
            let mut table = write_txn.open_table(AUTH_CONTAINERS_TABLE)?;
            table.insert(rec.id.as_str(), payload.as_slice())?;
        }
        write_txn.commit()?;
        Ok(())
    }

    /// Read a container record by `id`.
    pub fn get_container(&self, id: &str) -> Result<Option<ContainerRecord>, StoreError> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(AUTH_CONTAINERS_TABLE)?;
        let Some(guard) = table.get(id)? else {
            return Ok(None);
        };
        let rec: ContainerRecord = serde_json::from_slice(guard.value())?;
        Ok(Some(rec))
    }

    /// List all stored container records.
    pub fn list_containers(&self) -> Result<Vec<ContainerRecord>, StoreError> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(AUTH_CONTAINERS_TABLE)?;
        let mut out = Vec::new();
        for row in table.iter()? {
            let (_, val) = row?;
            let rec: ContainerRecord = serde_json::from_slice(val.value())?;
            out.push(rec);
        }
        Ok(out)
    }

    /// Atomically delete a container record by `id`.
    ///
    /// Returns `true` if a container existed and was removed.
    pub fn delete_container(&self, id: &str) -> Result<bool, StoreError> {
        let write_txn = self.db.begin_write()?;
        let removed = {
            let mut table = write_txn.open_table(AUTH_CONTAINERS_TABLE)?;
            table.remove(id)?.is_some()
        };
        write_txn.commit()?;
        Ok(removed)
    }

    /// Atomically insert or update a passkey record keyed by `rec.id`.
    pub fn put_passkey(&self, rec: &PasskeyRecord) -> Result<(), StoreError> {
        let payload = serde_json::to_vec(rec)?;
        let write_txn = self.db.begin_write()?;
        {
            let mut table = write_txn.open_table(PASSKEYS_TABLE)?;
            table.insert(rec.id.as_str(), payload.as_slice())?;
        }
        write_txn.commit()?;
        Ok(())
    }

    /// Read a passkey record by `id`.
    pub fn get_passkey(&self, id: &str) -> Result<Option<PasskeyRecord>, StoreError> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(PASSKEYS_TABLE)?;
        let Some(guard) = table.get(id)? else {
            return Ok(None);
        };
        let rec: PasskeyRecord = serde_json::from_slice(guard.value())?;
        Ok(Some(rec))
    }

    /// List all stored passkey records.
    pub fn list_passkeys(&self) -> Result<Vec<PasskeyRecord>, StoreError> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(PASSKEYS_TABLE)?;
        let mut out = Vec::new();
        for row in table.iter()? {
            let (_, val) = row?;
            let rec: PasskeyRecord = serde_json::from_slice(val.value())?;
            out.push(rec);
        }
        Ok(out)
    }

    /// Atomically delete a passkey record by `id`.
    ///
    /// Returns `true` if a passkey existed and was removed.
    pub fn delete_passkey(&self, id: &str) -> Result<bool, StoreError> {
        let write_txn = self.db.begin_write()?;
        let removed = {
            let mut table = write_txn.open_table(PASSKEYS_TABLE)?;
            table.remove(id)?.is_some()
        };
        write_txn.commit()?;
        Ok(removed)
    }
}
