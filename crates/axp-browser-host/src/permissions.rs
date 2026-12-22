//! Disjoint authority brokers separating human site permissions from AXP agent grants.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Mutex;

use axp_browser_proto::{AgentGrantScope, ModalityKind, PermissionDecision, PermissionKind};
use redb::{Database, ReadableTable, TableDefinition, backends::InMemoryBackend};

use crate::error::HostError;

const PERMISSIONS_TABLE: TableDefinition<(&str, &str, &str, &str), u8> =
    TableDefinition::new("site_permissions");

/// A single persisted human site permission record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredPermission {
    /// Top-level site owning the tab.
    pub top_site: String,
    /// Requesting frame origin.
    pub origin: String,
    /// Requested permission kind.
    pub kind: PermissionKind,
    /// Persisted human decision.
    pub decision: PermissionDecision,
}

fn parse_permission_kind(value: &str) -> Option<PermissionKind> {
    match value {
        "camera" => Some(PermissionKind::Camera),
        "microphone" => Some(PermissionKind::Microphone),
        "notifications" => Some(PermissionKind::Notifications),
        "javascript" => Some(PermissionKind::JavaScript),
        "clipboard_read" => Some(PermissionKind::ClipboardRead),
        "clipboard_write" => Some(PermissionKind::ClipboardWrite),
        "geolocation" => Some(PermissionKind::Geolocation),
        "autoplay" => Some(PermissionKind::Autoplay),
        "webauthn" => Some(PermissionKind::WebAuthn),
        "local_network" => Some(PermissionKind::LocalNetwork),
        _ => None,
    }
}

/// Human-plane site permission broker backed by `redb`.
///
/// Shares zero mutable state with [`AgentGrantBroker`]: AXP agent sessions cannot
/// read, grant, or elevate human site permissions.
pub struct SitePermissionBroker {
    db: Database,
}

impl SitePermissionBroker {
    /// Open or create a persistent `permissions.redb` database at `path`.
    pub fn open(path: &Path) -> Result<Self, HostError> {
        let db = Database::create(path)
            .map_err(|err| HostError::Storage(format!("open permissions db: {err}")))?;
        Self::init(db)
    }

    /// Create an ephemeral in-memory permission database for tests.
    pub fn in_memory() -> Result<Self, HostError> {
        let db = Database::builder()
            .create_with_backend(InMemoryBackend::new())
            .map_err(|err| HostError::Storage(format!("create in-memory permissions db: {err}")))?;
        Self::init(db)
    }

    fn init(db: Database) -> Result<Self, HostError> {
        let write_txn = db
            .begin_write()
            .map_err(|err| HostError::Storage(format!("begin permissions write txn: {err}")))?;
        {
            let _table = write_txn
                .open_table(PERMISSIONS_TABLE)
                .map_err(|err| HostError::Storage(format!("open permissions table: {err}")))?;
        }
        write_txn
            .commit()
            .map_err(|err| HostError::Storage(format!("commit permissions init: {err}")))?;
        Ok(Self { db })
    }

    /// Look up the persisted decision for `(profile_id, top_site, origin, kind)`.
    ///
    /// Returns [`PermissionDecision::Prompt`] when no standing decision exists.
    pub fn get(
        &self,
        profile_id: &str,
        top_site: &str,
        origin: &str,
        kind: PermissionKind,
    ) -> Result<PermissionDecision, HostError> {
        let read_txn = self
            .db
            .begin_read()
            .map_err(|err| HostError::Storage(format!("begin permissions read txn: {err}")))?;
        let table = read_txn
            .open_table(PERMISSIONS_TABLE)
            .map_err(|err| HostError::Storage(format!("open permissions table: {err}")))?;
        let key = (profile_id, top_site, origin, kind.as_str());
        let decision = table
            .get(key)
            .map_err(|err| HostError::Storage(format!("read permission: {err}")))?
            .map(|guard| PermissionDecision::from_u8(guard.value()))
            .unwrap_or(PermissionDecision::Prompt);
        Ok(decision)
    }

    /// Persist `decision` for `(profile_id, top_site, origin, kind)`.
    pub fn set(
        &self,
        profile_id: &str,
        top_site: &str,
        origin: &str,
        kind: PermissionKind,
        decision: PermissionDecision,
    ) -> Result<(), HostError> {
        let write_txn = self
            .db
            .begin_write()
            .map_err(|err| HostError::Storage(format!("begin permissions write txn: {err}")))?;
        {
            let mut table = write_txn
                .open_table(PERMISSIONS_TABLE)
                .map_err(|err| HostError::Storage(format!("open permissions table: {err}")))?;
            let key = (profile_id, top_site, origin, kind.as_str());
            table
                .insert(key, decision.to_u8())
                .map_err(|err| HostError::Storage(format!("write permission: {err}")))?;
        }
        write_txn
            .commit()
            .map_err(|err| HostError::Storage(format!("commit permission write: {err}")))?;
        Ok(())
    }

    /// List all persisted decisions belonging to `profile_id`.
    pub fn list_profile(&self, profile_id: &str) -> Result<Vec<StoredPermission>, HostError> {
        let read_txn = self
            .db
            .begin_read()
            .map_err(|err| HostError::Storage(format!("begin permissions read txn: {err}")))?;
        let table = read_txn
            .open_table(PERMISSIONS_TABLE)
            .map_err(|err| HostError::Storage(format!("open permissions table: {err}")))?;
        let mut out = Vec::new();
        for entry in table
            .iter()
            .map_err(|err| HostError::Storage(format!("iterate permissions: {err}")))?
        {
            let (key, val) =
                entry.map_err(|err| HostError::Storage(format!("read permission entry: {err}")))?;
            let (p, top_site, origin, kind_str) = key.value();
            if p != profile_id {
                continue;
            }
            if let Some(kind) = parse_permission_kind(kind_str) {
                out.push(StoredPermission {
                    top_site: top_site.to_owned(),
                    origin: origin.to_owned(),
                    kind,
                    decision: PermissionDecision::from_u8(val.value()),
                });
            }
        }
        Ok(out)
    }

    /// Remove a single persisted decision for `(profile_id, top_site, origin, kind)`.
    ///
    /// Returns `true` if a row existed and was removed.
    pub fn remove(
        &self,
        profile_id: &str,
        top_site: &str,
        origin: &str,
        kind: PermissionKind,
    ) -> Result<bool, HostError> {
        let write_txn = self
            .db
            .begin_write()
            .map_err(|err| HostError::Storage(format!("begin permissions write txn: {err}")))?;
        let removed = {
            let mut table = write_txn
                .open_table(PERMISSIONS_TABLE)
                .map_err(|err| HostError::Storage(format!("open permissions table: {err}")))?;
            let key = (profile_id, top_site, origin, kind.as_str());
            table
                .remove(key)
                .map_err(|err| HostError::Storage(format!("remove permission: {err}")))?
                .is_some()
        };
        write_txn
            .commit()
            .map_err(|err| HostError::Storage(format!("commit permission remove: {err}")))?;
        Ok(removed)
    }

    /// Remove all persisted decisions matching `(profile_id, origin)`.
    ///
    /// Returns the number of deleted rows.
    pub fn clear_origin(&self, profile_id: &str, origin: &str) -> Result<usize, HostError> {
        self.clear_matching(|p, o| p == profile_id && o == origin)
    }

    /// Remove all persisted decisions belonging to `profile_id`.
    ///
    /// Returns the number of deleted rows.
    pub fn clear_profile(&self, profile_id: &str) -> Result<usize, HostError> {
        self.clear_matching(|p, _| p == profile_id)
    }

    fn clear_matching<F>(&self, predicate: F) -> Result<usize, HostError>
    where
        F: Fn(&str, &str) -> bool,
    {
        let write_txn = self
            .db
            .begin_write()
            .map_err(|err| HostError::Storage(format!("begin permissions clear txn: {err}")))?;
        let removed = {
            let mut table = write_txn
                .open_table(PERMISSIONS_TABLE)
                .map_err(|err| HostError::Storage(format!("open permissions table: {err}")))?;
            let mut to_delete = Vec::new();
            for entry in table
                .iter()
                .map_err(|err| HostError::Storage(format!("iterate permissions: {err}")))?
            {
                let (key, _) = entry
                    .map_err(|err| HostError::Storage(format!("read permission entry: {err}")))?;
                let (p, top_site, o, kind) = key.value();
                if predicate(p, o) {
                    to_delete.push((
                        p.to_owned(),
                        top_site.to_owned(),
                        o.to_owned(),
                        kind.to_owned(),
                    ));
                }
            }
            let count = to_delete.len();
            for (p, top_site, o, kind) in &to_delete {
                table
                    .remove((p.as_str(), top_site.as_str(), o.as_str(), kind.as_str()))
                    .map_err(|err| HostError::Storage(format!("remove permission: {err}")))?;
            }
            count
        };
        write_txn
            .commit()
            .map_err(|err| HostError::Storage(format!("commit permissions clear: {err}")))?;
        Ok(removed)
    }
}

struct SessionGrantState {
    scope: AgentGrantScope,
    actions_used: u64,
}

#[derive(Default)]
struct AgentGrantInner {
    sessions: BTreeMap<u64, SessionGrantState>,
    tab_modalities: BTreeMap<(u64, u64), BTreeSet<ModalityKind>>,
}

/// AXP agent-plane grant broker enforcing independent modalities and action budgets.
///
/// Shares zero mutable state with [`SitePermissionBroker`] and exposes zero renderer
/// IPC surface.
pub struct AgentGrantBroker {
    inner: Mutex<AgentGrantInner>,
}

impl Default for AgentGrantBroker {
    fn default() -> Self {
        Self::new()
    }
}

impl AgentGrantBroker {
    /// Create an empty agent grant broker.
    #[must_use]
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(AgentGrantInner::default()),
        }
    }

    /// Register or replace the [`AgentGrantScope`] for `session_id`.
    ///
    /// Resets the action counter for `session_id` to zero and clears prior
    /// per-tab modality grants for `session_id`.
    pub fn grant_session(&self, session_id: u64, scope: AgentGrantScope) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.sessions.insert(
                session_id,
                SessionGrantState {
                    scope,
                    actions_used: 0,
                },
            );
            guard
                .tab_modalities
                .retain(|&(sid, _), _| sid != session_id);
        }
    }

    /// Revoke all session and per-tab modality grants for `session_id`.
    pub fn revoke_session(&self, session_id: u64) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.sessions.remove(&session_id);
            guard
                .tab_modalities
                .retain(|&(sid, _), _| sid != session_id);
        }
    }

    /// Grant an explicit per-tab `modality` to `session_id` on `tab_id`.
    ///
    /// Modalities are independent: granting [`ModalityKind::Semantic`] never grants
    /// any other modality.
    pub fn grant_tab_modality(&self, session_id: u64, tab_id: u64, modality: ModalityKind) {
        if let Ok(mut guard) = self.inner.lock() {
            guard
                .tab_modalities
                .entry((session_id, tab_id))
                .or_default()
                .insert(modality);
        }
    }

    /// Revoke a per-tab `modality` from `session_id` on `tab_id`.
    pub fn revoke_tab_modality(&self, session_id: u64, tab_id: u64, modality: ModalityKind) {
        if let Ok(mut guard) = self.inner.lock()
            && let Some(set) = guard.tab_modalities.get_mut(&(session_id, tab_id))
        {
            set.remove(&modality);
            if set.is_empty() {
                guard.tab_modalities.remove(&(session_id, tab_id));
            }
        }
    }

    /// Check whether `session_id` may access `modality` on `(tab_id, profile_id)`.
    ///
    /// Requires the session to exist, permit `profile_id`, and hold `modality` either
    /// at session scope or on the specific `tab_id`.
    #[must_use]
    pub fn check_modality(
        &self,
        session_id: u64,
        tab_id: u64,
        profile_id: &str,
        modality: ModalityKind,
    ) -> bool {
        let Ok(guard) = self.inner.lock() else {
            return false;
        };
        let Some(state) = guard.sessions.get(&session_id) else {
            return false;
        };
        if !state.scope.permits_profile(profile_id) {
            return false;
        }
        if state.scope.permits_modality(modality) {
            return true;
        }
        guard
            .tab_modalities
            .get(&(session_id, tab_id))
            .is_some_and(|set| set.contains(&modality))
    }

    /// Check whether `session_id` may invoke `capability` in `profile_id`.
    #[must_use]
    pub fn check_capability(&self, session_id: u64, profile_id: &str, capability: &str) -> bool {
        let Ok(guard) = self.inner.lock() else {
            return false;
        };
        guard.sessions.get(&session_id).is_some_and(|state| {
            state.scope.permits_profile(profile_id) && state.scope.permits_capability(capability)
        })
    }

    /// Consume one action unit from `session_id`'s action budget.
    ///
    /// Returns the updated total action count on success, or [`HostError::InvalidParams`]
    /// if the session is unknown or its `max_actions` budget is exhausted.
    pub fn consume_action_budget(&self, session_id: u64) -> Result<u64, HostError> {
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| HostError::Storage("agent grant lock poisoned".to_owned()))?;
        let state = guard.sessions.get_mut(&session_id).ok_or_else(|| {
            HostError::InvalidParams(format!("unknown agent session {session_id}"))
        })?;
        if let Some(limit) = state.scope.max_actions
            && state.actions_used >= limit
        {
            return Err(HostError::InvalidParams(format!(
                "action budget exhausted for agent session {session_id} (limit {limit})"
            )));
        }
        state.actions_used = state.actions_used.saturating_add(1);
        Ok(state.actions_used)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn site_permissions_persist_and_clear_by_origin_and_profile() -> Result<(), HostError> {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let dir =
            std::env::temp_dir().join(format!("axp-perms-test-{}-{nonce}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("mkdir");
        let db_path = dir.join("permissions.redb");

        {
            let broker = SitePermissionBroker::open(&db_path)?;
            assert_eq!(
                broker.get(
                    "work",
                    "https://a.test",
                    "https://a.test",
                    PermissionKind::Camera
                )?,
                PermissionDecision::Prompt
            );
            broker.set(
                "work",
                "https://a.test",
                "https://a.test",
                PermissionKind::Camera,
                PermissionDecision::Allow,
            )?;
            broker.set(
                "work",
                "https://a.test",
                "https://b.test",
                PermissionKind::WebAuthn,
                PermissionDecision::Deny,
            )?;
            broker.set(
                "personal",
                "https://a.test",
                "https://a.test",
                PermissionKind::Camera,
                PermissionDecision::Deny,
            )?;
        }

        let reopened = SitePermissionBroker::open(&db_path)?;
        assert_eq!(
            reopened.get(
                "work",
                "https://a.test",
                "https://a.test",
                PermissionKind::Camera
            )?,
            PermissionDecision::Allow
        );
        assert_eq!(reopened.clear_origin("work", "https://a.test")?, 1);
        assert_eq!(
            reopened.get(
                "work",
                "https://a.test",
                "https://a.test",
                PermissionKind::Camera
            )?,
            PermissionDecision::Prompt
        );
        assert_eq!(
            reopened.get(
                "work",
                "https://a.test",
                "https://b.test",
                PermissionKind::WebAuthn
            )?,
            PermissionDecision::Deny
        );
        assert_eq!(reopened.clear_profile("work")?, 1);
        assert_eq!(
            reopened.get(
                "personal",
                "https://a.test",
                "https://a.test",
                PermissionKind::Camera
            )?,
            PermissionDecision::Deny
        );

        let _ = std::fs::remove_dir_all(&dir);
        Ok(())
    }

    #[test]
    fn agent_grant_broker_isolates_modalities_and_enforces_budget() -> Result<(), HostError> {
        let broker = AgentGrantBroker::new();
        let mut scope = AgentGrantScope::default();
        scope.allowed_profiles.insert("work".to_owned());
        scope.capabilities.insert("browser.observe".to_owned());
        scope.modalities.insert(ModalityKind::Semantic);
        scope.max_actions = Some(2);

        broker.grant_session(7, scope);
        assert!(broker.check_capability(7, "work", "browser.observe"));
        assert!(!broker.check_capability(7, "personal", "browser.observe"));
        assert!(!broker.check_capability(7, "work", "browser.act"));

        assert!(broker.check_modality(7, 1, "work", ModalityKind::Semantic));
        assert!(!broker.check_modality(7, 1, "work", ModalityKind::Image));
        assert!(!broker.check_modality(7, 1, "work", ModalityKind::Video));
        assert!(!broker.check_modality(7, 1, "work", ModalityKind::Audio));
        assert!(!broker.check_modality(7, 1, "work", ModalityKind::Events));

        broker.grant_tab_modality(7, 1, ModalityKind::Image);
        assert!(broker.check_modality(7, 1, "work", ModalityKind::Image));
        assert!(!broker.check_modality(7, 2, "work", ModalityKind::Image));
        broker.revoke_tab_modality(7, 1, ModalityKind::Image);
        assert!(!broker.check_modality(7, 1, "work", ModalityKind::Image));

        assert_eq!(broker.consume_action_budget(7)?, 1);
        assert_eq!(broker.consume_action_budget(7)?, 2);
        assert!(broker.consume_action_budget(7).is_err());

        broker.revoke_session(7);
        assert!(!broker.check_modality(7, 1, "work", ModalityKind::Semantic));
        assert!(broker.consume_action_budget(7).is_err());
        Ok(())
    }

    #[test]
    fn list_profile_and_remove_operate_on_exact_rows() -> Result<(), HostError> {
        let broker = SitePermissionBroker::in_memory()?;
        broker.set(
            "work",
            "https://a.test",
            "https://a.test",
            PermissionKind::Geolocation,
            PermissionDecision::Allow,
        )?;
        broker.set(
            "work",
            "https://b.test",
            "https://b.test",
            PermissionKind::Camera,
            PermissionDecision::Deny,
        )?;
        broker.set(
            "personal",
            "https://c.test",
            "https://c.test",
            PermissionKind::Microphone,
            PermissionDecision::Allow,
        )?;

        let work_entries = broker.list_profile("work")?;
        assert_eq!(
            work_entries,
            vec![
                StoredPermission {
                    top_site: "https://a.test".to_owned(),
                    origin: "https://a.test".to_owned(),
                    kind: PermissionKind::Geolocation,
                    decision: PermissionDecision::Allow,
                },
                StoredPermission {
                    top_site: "https://b.test".to_owned(),
                    origin: "https://b.test".to_owned(),
                    kind: PermissionKind::Camera,
                    decision: PermissionDecision::Deny,
                },
            ]
        );

        assert!(broker.remove(
            "work",
            "https://a.test",
            "https://a.test",
            PermissionKind::Geolocation,
        )?);
        assert!(!broker.remove(
            "work",
            "https://a.test",
            "https://a.test",
            PermissionKind::Geolocation,
        )?);
        assert_eq!(
            broker.get(
                "work",
                "https://a.test",
                "https://a.test",
                PermissionKind::Geolocation,
            )?,
            PermissionDecision::Prompt
        );
        assert_eq!(broker.list_profile("work")?.len(), 1);
        assert_eq!(broker.list_profile("personal")?.len(), 1);
        Ok(())
    }
}
