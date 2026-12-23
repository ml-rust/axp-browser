//! Durable devtools session, breakpoint, and network-rule storage for [`BrowserStore`].

use redb::ReadableTable;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::StoreError;
use crate::store::BrowserStore;
use crate::tables::{
    DEVTOOLS_BREAKPOINTS_TABLE, DEVTOOLS_NET_RULES_TABLE, DEVTOOLS_SESSIONS_TABLE,
};

/// Durable state for a tab's developer tools session.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DevToolsSessionRecord {
    /// Tab identifier owning this devtools session.
    pub tab_id: u64,
    /// Whether developer tools are currently open for the tab.
    pub open: bool,
    /// Currently active devtools panel name.
    pub active_panel: String,
    /// Whether the JavaScript debugger is enabled.
    pub debugger_enabled: bool,
    /// Whether JavaScript execution is currently paused.
    pub paused: bool,
    /// Active network throttling profile identifier, if any.
    pub throttle_profile: Option<String>,
    /// Whether network request interception is enabled.
    pub intercept_enabled: bool,
    /// Whether CSS/JS coverage recording is active.
    pub coverage_active: bool,
    /// Whether performance trace recording is active.
    pub perf_recording: bool,
    /// Active emulation settings as a JSON object.
    pub emulation: Value,
    /// Captured console log entries.
    pub console_entries: Vec<Value>,
    /// Captured network request entries.
    pub network_entries: Vec<Value>,
    /// Unix timestamp in milliseconds of the last update.
    pub updated_at_ms: u64,
}

/// Durable debugger breakpoint bound to a script location.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DevToolsBreakpointRecord {
    /// Unique breakpoint identifier.
    pub id: String,
    /// Tab identifier owning this breakpoint.
    pub tab_id: u64,
    /// Script URL where the breakpoint is set.
    pub url: String,
    /// Line number within the script.
    pub line: u32,
    /// Column number within the script line.
    pub column: u32,
    /// Optional conditional expression that must evaluate to true to pause.
    pub condition: Option<String>,
    /// Whether the breakpoint is currently enabled.
    pub enabled: bool,
}

/// Durable network interception or mock rule.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DevToolsNetRuleRecord {
    /// Unique network rule identifier.
    pub id: String,
    /// Tab identifier owning this rule.
    pub tab_id: u64,
    /// URL pattern matched by this rule.
    pub url_pattern: String,
    /// Rule action (`"block"`, `"mock"`, etc.).
    pub action: String,
    /// HTTP status code returned for mock responses.
    pub status_code: u16,
    /// Response body returned for mock responses.
    pub body: String,
    /// Response headers as a JSON object.
    pub headers: Value,
}

impl BrowserStore {
    /// Atomically insert or update a devtools session record.
    pub fn put_devtools_session(&self, record: &DevToolsSessionRecord) -> Result<(), StoreError> {
        let key = record.tab_id.to_string();
        let payload = serde_json::to_string(record)?;
        let write_txn = self.db.begin_write()?;
        {
            let mut table = write_txn.open_table(DEVTOOLS_SESSIONS_TABLE)?;
            table.insert(key.as_str(), payload.as_str())?;
        }
        write_txn.commit()?;
        Ok(())
    }

    /// Fetch a devtools session record by `tab_id`, if present.
    pub fn get_devtools_session(
        &self,
        tab_id: u64,
    ) -> Result<Option<DevToolsSessionRecord>, StoreError> {
        let key = tab_id.to_string();
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(DEVTOOLS_SESSIONS_TABLE)?;
        let Some(guard) = table.get(key.as_str())? else {
            return Ok(None);
        };
        let record = serde_json::from_str(guard.value())?;
        Ok(Some(record))
    }

    /// List all devtools session records sorted by ascending `tab_id`.
    pub fn list_devtools_sessions(&self) -> Result<Vec<DevToolsSessionRecord>, StoreError> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(DEVTOOLS_SESSIONS_TABLE)?;
        let mut sessions = Vec::new();
        for entry in table.iter()? {
            let (_key, val) = entry?;
            let record: DevToolsSessionRecord = serde_json::from_str(val.value())?;
            sessions.push(record);
        }
        sessions.sort_by_key(|s| s.tab_id);
        Ok(sessions)
    }

    /// Atomically insert or update a devtools breakpoint record.
    pub fn put_devtools_breakpoint(
        &self,
        record: &DevToolsBreakpointRecord,
    ) -> Result<(), StoreError> {
        let payload = serde_json::to_string(record)?;
        let write_txn = self.db.begin_write()?;
        {
            let mut table = write_txn.open_table(DEVTOOLS_BREAKPOINTS_TABLE)?;
            table.insert(record.id.as_str(), payload.as_str())?;
        }
        write_txn.commit()?;
        Ok(())
    }

    /// List devtools breakpoint records, optionally filtered by `tab_id`.
    pub fn list_devtools_breakpoints(
        &self,
        tab_id: Option<u64>,
    ) -> Result<Vec<DevToolsBreakpointRecord>, StoreError> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(DEVTOOLS_BREAKPOINTS_TABLE)?;
        let mut breakpoints = Vec::new();
        for entry in table.iter()? {
            let (_key, val) = entry?;
            let record: DevToolsBreakpointRecord = serde_json::from_str(val.value())?;
            if tab_id.is_none_or(|id| record.tab_id == id) {
                breakpoints.push(record);
            }
        }
        breakpoints.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(breakpoints)
    }

    /// Atomically remove a devtools breakpoint record by `id`.
    pub fn delete_devtools_breakpoint(
        &self,
        id: &str,
    ) -> Result<Option<DevToolsBreakpointRecord>, StoreError> {
        let write_txn = self.db.begin_write()?;
        let removed = {
            let mut table = write_txn.open_table(DEVTOOLS_BREAKPOINTS_TABLE)?;
            match table.remove(id)? {
                Some(guard) => Some(serde_json::from_str(guard.value())?),
                None => None,
            }
        };
        write_txn.commit()?;
        Ok(removed)
    }

    /// Atomically insert or update a devtools network rule record.
    pub fn put_devtools_net_rule(&self, record: &DevToolsNetRuleRecord) -> Result<(), StoreError> {
        let payload = serde_json::to_string(record)?;
        let write_txn = self.db.begin_write()?;
        {
            let mut table = write_txn.open_table(DEVTOOLS_NET_RULES_TABLE)?;
            table.insert(record.id.as_str(), payload.as_str())?;
        }
        write_txn.commit()?;
        Ok(())
    }

    /// List devtools network rule records, optionally filtered by `tab_id`.
    pub fn list_devtools_net_rules(
        &self,
        tab_id: Option<u64>,
    ) -> Result<Vec<DevToolsNetRuleRecord>, StoreError> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(DEVTOOLS_NET_RULES_TABLE)?;
        let mut rules = Vec::new();
        for entry in table.iter()? {
            let (_key, val) = entry?;
            let record: DevToolsNetRuleRecord = serde_json::from_str(val.value())?;
            if tab_id.is_none_or(|id| record.tab_id == id) {
                rules.push(record);
            }
        }
        rules.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(rules)
    }

    /// Atomically remove a devtools network rule record by `id`.
    pub fn delete_devtools_net_rule(
        &self,
        id: &str,
    ) -> Result<Option<DevToolsNetRuleRecord>, StoreError> {
        let write_txn = self.db.begin_write()?;
        let removed = {
            let mut table = write_txn.open_table(DEVTOOLS_NET_RULES_TABLE)?;
            match table.remove(id)? {
                Some(guard) => Some(serde_json::from_str(guard.value())?),
                None => None,
            }
        };
        write_txn.commit()?;
        Ok(removed)
    }
}
