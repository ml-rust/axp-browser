//! Durable tab-group and workspace accessors for [`BrowserStore`].

use redb::ReadableTable;

use crate::daily_tables::{StoredTabGroup, StoredWorkspace, TAB_GROUPS_TABLE, WORKSPACES_TABLE};
use crate::error::StoreError;
use crate::store::BrowserStore;

impl BrowserStore {
    /// Atomically insert or update a tab group record.
    pub fn save_tab_group(&self, group: &StoredTabGroup) -> Result<(), StoreError> {
        let payload = serde_json::to_string(group)?;
        let write_txn = self.db.begin_write()?;
        {
            let mut table = write_txn.open_table(TAB_GROUPS_TABLE)?;
            table.insert(group.id.as_str(), payload.as_str())?;
        }
        write_txn.commit()?;
        Ok(())
    }

    /// Fetch a tab group by `id`, returning `Ok(None)` if absent.
    pub fn get_tab_group(&self, id: &str) -> Result<Option<StoredTabGroup>, StoreError> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(TAB_GROUPS_TABLE)?;
        let Some(value) = table.get(id)? else {
            return Ok(None);
        };
        Ok(Some(serde_json::from_str(value.value())?))
    }

    /// List all stored tab groups ordered by `(order, id)`.
    pub fn list_tab_groups(&self) -> Result<Vec<StoredTabGroup>, StoreError> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(TAB_GROUPS_TABLE)?;
        let mut out = Vec::new();
        for entry in table.iter()? {
            let (_key, value) = entry?;
            out.push(serde_json::from_str::<StoredTabGroup>(value.value())?);
        }
        out.sort_by(|a, b| a.order.cmp(&b.order).then_with(|| a.id.cmp(&b.id)));
        Ok(out)
    }

    /// Atomically remove a tab group by `id`, returning the removed group if present.
    pub fn remove_tab_group(&self, id: &str) -> Result<Option<StoredTabGroup>, StoreError> {
        let write_txn = self.db.begin_write()?;
        let removed_json = {
            let mut table = write_txn.open_table(TAB_GROUPS_TABLE)?;
            table.remove(id)?.map(|v| v.value().to_owned())
        };
        write_txn.commit()?;
        match removed_json {
            Some(raw) => Ok(Some(serde_json::from_str(&raw)?)),
            None => Ok(None),
        }
    }

    /// Atomically insert or update a workspace record.
    pub fn save_workspace(&self, workspace: &StoredWorkspace) -> Result<(), StoreError> {
        let payload = serde_json::to_string(workspace)?;
        let write_txn = self.db.begin_write()?;
        {
            let mut table = write_txn.open_table(WORKSPACES_TABLE)?;
            table.insert(workspace.id.as_str(), payload.as_str())?;
        }
        write_txn.commit()?;
        Ok(())
    }

    /// Fetch a workspace by `id`, returning `Ok(None)` if absent.
    pub fn get_workspace(&self, id: &str) -> Result<Option<StoredWorkspace>, StoreError> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(WORKSPACES_TABLE)?;
        let Some(value) = table.get(id)? else {
            return Ok(None);
        };
        Ok(Some(serde_json::from_str(value.value())?))
    }

    /// List all stored workspaces ordered by `id`.
    pub fn list_workspaces(&self) -> Result<Vec<StoredWorkspace>, StoreError> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(WORKSPACES_TABLE)?;
        let mut out = Vec::new();
        for entry in table.iter()? {
            let (_key, value) = entry?;
            out.push(serde_json::from_str::<StoredWorkspace>(value.value())?);
        }
        out.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(out)
    }

    /// Atomically remove a workspace by `id`, returning the removed workspace if present.
    pub fn remove_workspace(&self, id: &str) -> Result<Option<StoredWorkspace>, StoreError> {
        let write_txn = self.db.begin_write()?;
        let removed_json = {
            let mut table = write_txn.open_table(WORKSPACES_TABLE)?;
            table.remove(id)?.map(|v| v.value().to_owned())
        };
        write_txn.commit()?;
        match removed_json {
            Some(raw) => Ok(Some(serde_json::from_str(&raw)?)),
            None => Ok(None),
        }
    }

    /// Atomically mark `id` as the sole active workspace.
    ///
    /// Returns `Ok(None)` if no workspace with `id` exists.
    pub fn set_active_workspace(&self, id: &str) -> Result<Option<StoredWorkspace>, StoreError> {
        let write_txn = self.db.begin_write()?;
        let activated = {
            let mut table = write_txn.open_table(WORKSPACES_TABLE)?;
            let mut records = Vec::new();
            for entry in table.iter()? {
                let (_key, value) = entry?;
                records.push(serde_json::from_str::<StoredWorkspace>(value.value())?);
            }
            let mut target = None;
            for record in &mut records {
                let is_target = record.id == id;
                if record.active != is_target {
                    record.active = is_target;
                    let payload = serde_json::to_string(record)?;
                    table.insert(record.id.as_str(), payload.as_str())?;
                }
                if is_target {
                    target = Some(record.clone());
                }
            }
            target
        };
        write_txn.commit()?;
        Ok(activated)
    }
}
