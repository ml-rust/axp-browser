//! Durable settings accessors for [`BrowserStore`].

use redb::ReadableTable;

use crate::daily_tables::{SETTINGS_TABLE, StoredSetting};
use crate::error::StoreError;
use crate::store::BrowserStore;

impl BrowserStore {
    /// Fetch a setting by `key`, returning `Ok(None)` if absent.
    pub fn get_setting(&self, key: &str) -> Result<Option<StoredSetting>, StoreError> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(SETTINGS_TABLE)?;
        let Some(value) = table.get(key)? else {
            return Ok(None);
        };
        Ok(Some(serde_json::from_str(value.value())?))
    }

    /// Atomically insert or update a setting record.
    pub fn set_setting(&self, setting: &StoredSetting) -> Result<(), StoreError> {
        let payload = serde_json::to_string(setting)?;
        let write_txn = self.db.begin_write()?;
        {
            let mut table = write_txn.open_table(SETTINGS_TABLE)?;
            table.insert(setting.key.as_str(), payload.as_str())?;
        }
        write_txn.commit()?;
        Ok(())
    }

    /// List all stored settings ordered by `key`.
    pub fn list_settings(&self) -> Result<Vec<StoredSetting>, StoreError> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(SETTINGS_TABLE)?;
        let mut out = Vec::new();
        for entry in table.iter()? {
            let (_key, value) = entry?;
            out.push(serde_json::from_str::<StoredSetting>(value.value())?);
        }
        out.sort_by(|a, b| a.key.cmp(&b.key));
        Ok(out)
    }

    /// Search settings using a case-insensitive substring match on `key` or `category`.
    pub fn search_settings(&self, query: &str) -> Result<Vec<StoredSetting>, StoreError> {
        let needle = query.to_ascii_lowercase();
        let all = self.list_settings()?;
        if needle.is_empty() {
            return Ok(all);
        }
        Ok(all
            .into_iter()
            .filter(|s| {
                s.key.to_ascii_lowercase().contains(&needle)
                    || s.category.to_ascii_lowercase().contains(&needle)
            })
            .collect())
    }

    /// Atomically reset (clear) all stored settings.
    pub fn reset_settings(&self) -> Result<(), StoreError> {
        let write_txn = self.db.begin_write()?;
        {
            let mut table = write_txn.open_table(SETTINGS_TABLE)?;
            let keys: Vec<String> = table
                .iter()?
                .map(|r| r.map(|(k, _)| k.value().to_owned()))
                .collect::<Result<Vec<_>, _>>()?;
            for key in keys {
                let _ = table.remove(key.as_str())?;
            }
        }
        write_txn.commit()?;
        Ok(())
    }
}
