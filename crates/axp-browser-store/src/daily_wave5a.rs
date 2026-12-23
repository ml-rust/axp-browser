//! Durable credential metadata, autofill address, prompt queue, and site
//! permission storage for [`BrowserStore`].

use redb::ReadableTable;
use serde::{Deserialize, Serialize};

use crate::error::StoreError;
use crate::store::BrowserStore;
use crate::tables::{ADDRESSES_TABLE, CREDENTIALS_META_TABLE, PERMISSIONS_TABLE, PROMPTS_TABLE};

/// Durable credential metadata record (never stores raw passwords).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct CredentialMetaRecord {
    /// Unique credential metadata identifier.
    pub id: String,
    /// Associated site origin.
    pub origin: String,
    /// Saved account username or email.
    pub username: String,
    /// Optional user-facing label.
    pub label: String,
    /// Unix timestamp in milliseconds of the last update.
    pub updated_at_ms: u64,
}

/// Durable autofill address record.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct AddressRecord {
    /// Unique address identifier.
    pub id: String,
    /// Full recipient name.
    pub full_name: String,
    /// Street address line.
    pub street: String,
    /// City or locality.
    pub city: String,
    /// Postal or ZIP code.
    pub postal_code: String,
    /// Country name or ISO code.
    pub country: String,
    /// Contact email address.
    pub email: String,
    /// Contact phone number.
    pub phone: String,
    /// Unix timestamp in milliseconds of the last update.
    pub updated_at_ms: u64,
}

/// Durable queued prompt record (permission, notification, or infobar).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct PromptItemRecord {
    /// Unique prompt identifier.
    pub id: String,
    /// Prompt kind (`"permission"`, `"notification"`, or `"infobar"`).
    pub kind: String,
    /// Origin that raised the prompt.
    pub origin: String,
    /// Short prompt title.
    pub title: String,
    /// Prompt body text.
    pub body: String,
    /// Current lifecycle status.
    pub status: String,
    /// Unix timestamp in milliseconds when the prompt was created.
    pub created_at_ms: u64,
}

/// Durable per-origin site permission record.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct SitePermissionRecord {
    /// Unique permission key (typically `origin|permission`).
    pub key: String,
    /// Site origin.
    pub origin: String,
    /// Permission name.
    pub permission: String,
    /// Decision (`"allow"`, `"allow_once"`, `"deny"`, or `"prompt"`).
    pub decision: String,
    /// Unix timestamp in milliseconds of the last update.
    pub updated_at_ms: u64,
}

impl BrowserStore {
    /// Atomically insert or update a credential metadata record.
    pub fn put_credential_meta(&self, record: &CredentialMetaRecord) -> Result<(), StoreError> {
        let payload = serde_json::to_vec(record)?;
        let write_txn = self.db.begin_write()?;
        {
            let mut table = write_txn.open_table(CREDENTIALS_META_TABLE)?;
            table.insert(record.id.as_str(), payload.as_slice())?;
        }
        write_txn.commit()?;
        Ok(())
    }

    /// Read a credential metadata record by `id`.
    pub fn get_credential_meta(
        &self,
        id: &str,
    ) -> Result<Option<CredentialMetaRecord>, StoreError> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(CREDENTIALS_META_TABLE)?;
        let Some(guard) = table.get(id)? else {
            return Ok(None);
        };
        Ok(Some(serde_json::from_slice(guard.value())?))
    }

    /// List all credential metadata records in ascending `id` order.
    pub fn list_credentials_meta(&self) -> Result<Vec<CredentialMetaRecord>, StoreError> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(CREDENTIALS_META_TABLE)?;
        let mut out = Vec::new();
        for entry in table.iter()? {
            let (_, value) = entry?;
            out.push(serde_json::from_slice(value.value())?);
        }
        Ok(out)
    }

    /// Atomically delete a credential metadata record by `id`.
    ///
    /// Returns `true` if a record existed and was removed.
    pub fn delete_credential_meta(&self, id: &str) -> Result<bool, StoreError> {
        let write_txn = self.db.begin_write()?;
        let removed = {
            let mut table = write_txn.open_table(CREDENTIALS_META_TABLE)?;
            table.remove(id)?.is_some()
        };
        write_txn.commit()?;
        Ok(removed)
    }

    /// Atomically insert or update an autofill address record.
    pub fn put_address(&self, record: &AddressRecord) -> Result<(), StoreError> {
        let payload = serde_json::to_vec(record)?;
        let write_txn = self.db.begin_write()?;
        {
            let mut table = write_txn.open_table(ADDRESSES_TABLE)?;
            table.insert(record.id.as_str(), payload.as_slice())?;
        }
        write_txn.commit()?;
        Ok(())
    }

    /// Read an autofill address record by `id`.
    pub fn get_address(&self, id: &str) -> Result<Option<AddressRecord>, StoreError> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(ADDRESSES_TABLE)?;
        let Some(guard) = table.get(id)? else {
            return Ok(None);
        };
        Ok(Some(serde_json::from_slice(guard.value())?))
    }

    /// List all autofill address records in ascending `id` order.
    pub fn list_addresses(&self) -> Result<Vec<AddressRecord>, StoreError> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(ADDRESSES_TABLE)?;
        let mut out = Vec::new();
        for entry in table.iter()? {
            let (_, value) = entry?;
            out.push(serde_json::from_slice(value.value())?);
        }
        Ok(out)
    }

    /// Atomically delete an autofill address record by `id`.
    ///
    /// Returns `true` if a record existed and was removed.
    pub fn delete_address(&self, id: &str) -> Result<bool, StoreError> {
        let write_txn = self.db.begin_write()?;
        let removed = {
            let mut table = write_txn.open_table(ADDRESSES_TABLE)?;
            table.remove(id)?.is_some()
        };
        write_txn.commit()?;
        Ok(removed)
    }

    /// Atomically insert or update a prompt queue item record.
    pub fn put_prompt_item(&self, record: &PromptItemRecord) -> Result<(), StoreError> {
        let payload = serde_json::to_vec(record)?;
        let write_txn = self.db.begin_write()?;
        {
            let mut table = write_txn.open_table(PROMPTS_TABLE)?;
            table.insert(record.id.as_str(), payload.as_slice())?;
        }
        write_txn.commit()?;
        Ok(())
    }

    /// Read a prompt queue item record by `id`.
    pub fn get_prompt_item(&self, id: &str) -> Result<Option<PromptItemRecord>, StoreError> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(PROMPTS_TABLE)?;
        let Some(guard) = table.get(id)? else {
            return Ok(None);
        };
        Ok(Some(serde_json::from_slice(guard.value())?))
    }

    /// List all prompt queue item records in ascending `id` order.
    pub fn list_prompt_items(&self) -> Result<Vec<PromptItemRecord>, StoreError> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(PROMPTS_TABLE)?;
        let mut out = Vec::new();
        for entry in table.iter()? {
            let (_, value) = entry?;
            out.push(serde_json::from_slice(value.value())?);
        }
        Ok(out)
    }

    /// Atomically delete a prompt queue item record by `id`.
    ///
    /// Returns `true` if a record existed and was removed.
    pub fn delete_prompt_item(&self, id: &str) -> Result<bool, StoreError> {
        let write_txn = self.db.begin_write()?;
        let removed = {
            let mut table = write_txn.open_table(PROMPTS_TABLE)?;
            table.remove(id)?.is_some()
        };
        write_txn.commit()?;
        Ok(removed)
    }

    /// Atomically insert or update a site permission record.
    pub fn put_site_permission(&self, record: &SitePermissionRecord) -> Result<(), StoreError> {
        let payload = serde_json::to_vec(record)?;
        let write_txn = self.db.begin_write()?;
        {
            let mut table = write_txn.open_table(PERMISSIONS_TABLE)?;
            table.insert(record.key.as_str(), payload.as_slice())?;
        }
        write_txn.commit()?;
        Ok(())
    }

    /// Read a site permission record by `key`.
    pub fn get_site_permission(
        &self,
        key: &str,
    ) -> Result<Option<SitePermissionRecord>, StoreError> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(PERMISSIONS_TABLE)?;
        let Some(guard) = table.get(key)? else {
            return Ok(None);
        };
        Ok(Some(serde_json::from_slice(guard.value())?))
    }

    /// List all site permission records in ascending `key` order.
    pub fn list_site_permissions(&self) -> Result<Vec<SitePermissionRecord>, StoreError> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(PERMISSIONS_TABLE)?;
        let mut out = Vec::new();
        for entry in table.iter()? {
            let (_, value) = entry?;
            out.push(serde_json::from_slice(value.value())?);
        }
        Ok(out)
    }

    /// Atomically delete a site permission record by `key`.
    ///
    /// Returns `true` if a record existed and was removed.
    pub fn delete_site_permission(&self, key: &str) -> Result<bool, StoreError> {
        let write_txn = self.db.begin_write()?;
        let removed = {
            let mut table = write_txn.open_table(PERMISSIONS_TABLE)?;
            table.remove(key)?.is_some()
        };
        write_txn.commit()?;
        Ok(removed)
    }

    /// Atomically clear site permissions globally (`None`) or matching `origin`.
    ///
    /// Returns the number of removed permission records.
    pub fn clear_site_permissions(&self, origin: Option<&str>) -> Result<u64, StoreError> {
        let write_txn = self.db.begin_write()?;
        let removed = {
            let mut table = write_txn.open_table(PERMISSIONS_TABLE)?;
            let mut keys = Vec::new();
            for entry in table.iter()? {
                let (key, value) = entry?;
                if let Some(target_origin) = origin {
                    let record: SitePermissionRecord = serde_json::from_slice(value.value())?;
                    if record.origin == target_origin {
                        keys.push(key.value().to_owned());
                    }
                } else {
                    keys.push(key.value().to_owned());
                }
            }
            let mut count = 0u64;
            for key in keys {
                if table.remove(key.as_str())?.is_some() {
                    count = count.saturating_add(1);
                }
            }
            count
        };
        write_txn.commit()?;
        Ok(removed)
    }
}
